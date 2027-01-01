//! A temp home for `miso daemon`, the daemon process behind a kill-on-drop guard, and a
//! protocol-level Client that speaks raw NDJSON JSON-RPC over the socket.
//!
//! Integration tests see only the crate's public API and the wire is crate-private, so a Client
//! here writes the JSON the design's API table names and reads JSON back, never the typed
//! messages.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

/// How long any wait lasts before the test fails. Waits poll; they never sleep this long.
pub(crate) const WAIT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(20);

/// A throwaway user: runtime, state, config, cache and home directories, and a workspace to open
/// Sessions in, so nothing touches the real ones. Dropping it removes them.
pub(crate) struct Home {
    _dir: TempDir,
    run: PathBuf,
    state: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    home: PathBuf,
    pub(crate) workspace: PathBuf,
    /// Every daemon's provider calls go here and hang, so no test reaches the network.
    pub(crate) proxy: HungProxy,
}

impl Home {
    pub(crate) fn new() -> Self {
        // Under /tmp, not $TMPDIR: a Unix socket path is limited to about 100 bytes.
        let dir = tempfile::Builder::new()
            .prefix("md")
            .tempdir_in("/tmp")
            .expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical temp dir");
        let make = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir(&path).expect("create dir");
            path
        };
        let run = make("run");
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let state = make("state");
        let config = make("config");
        // The harness holds an OpenAI key, so pin the model to that provider rather than inherit
        // the built-in default.
        std::fs::create_dir(config.join("miso")).expect("create config dir");
        std::fs::write(
            config.join("miso").join("miso.toml"),
            "model = \"openai/gpt-6.2-sol\"\n",
        )
        .expect("write miso.toml");
        let cache = make("cache");
        // A fresh empty catalog stops the daemon's startup refresh from fetching, so the proxy
        // sees only provider calls.
        std::fs::create_dir(cache.join("miso")).expect("create cache dir");
        std::fs::write(cache.join("miso").join("models-dev.json"), "{}").expect("write cache");
        let home = make("home");
        let workspace = make("work");
        Self {
            _dir: dir,
            run,
            state,
            config,
            cache,
            home,
            workspace,
            proxy: HungProxy::start(),
        }
    }

    pub(crate) fn diagnostics(&self) -> Diagnostics {
        Diagnostics(vec![
            self.home.join("daemon.stderr"),
            self.state.join("miso").join("miso.log"),
        ])
    }

    pub(crate) fn socket(&self) -> PathBuf {
        self.run.join("miso").join("daemon.sock")
    }

    /// The `miso` binary with this home's isolated environment, run from the workspace.
    pub(crate) fn miso_command(&self) -> Command {
        self.command_for(Path::new(env!("CARGO_BIN_EXE_miso")))
    }

    /// `miso_command` for a `miso` at another path, such as a copy the test replaces.
    pub(crate) fn command_for(&self, program: &Path) -> Command {
        let proxy = self.proxy.url();
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            // The shell a daemon asks for a woken Session's environment, never the user's.
            .env("SHELL", "/bin/sh")
            .env("XDG_RUNTIME_DIR", &self.run)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("OPENAI_API_KEY", "sk-test")
            .env("HTTPS_PROXY", &proxy)
            .env("ALL_PROXY", &proxy)
            .current_dir(&self.workspace);
        command
    }

    /// This home's `auth.json`, where `miso auth` looks for it without `XDG_DATA_HOME`.
    pub(crate) fn auth_file(&self) -> PathBuf {
        let data = if cfg!(target_os = "macos") {
            self.home.join("Library").join("Application Support")
        } else {
            self.home.join(".local").join("share")
        };
        data.join("miso").join("auth.json")
    }

    /// Writes `contents` as this home's `auth.json`.
    pub(crate) fn write_auth_file(&self, contents: &str) {
        let file = self.auth_file();
        std::fs::create_dir_all(file.parent().expect("a parent"))
            .expect("create the auth directory");
        std::fs::write(file, contents).expect("write auth.json");
    }

    /// Adds `text`, TOML tables, to the end of this home's `miso.toml`.
    pub(crate) fn append_config(&self, text: &str) {
        let path = self.config.join("miso").join("miso.toml");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open miso.toml");
        writeln!(file, "\n{text}").expect("append to miso.toml");
    }

    /// Miso's config directory, which holds the Session Store.
    pub(crate) fn config_dir(&self) -> PathBuf {
        self.config.join("miso")
    }

    /// A directory of this home's own, for the files a test writes.
    pub(crate) fn scratch(&self) -> &Path {
        &self.home
    }

    /// Starts `miso daemon` in the foreground on this home.
    pub(crate) fn spawn_daemon(&self) -> Daemon {
        self.spawn(self.miso_command())
    }

    /// `spawn_daemon` for a user with no login and no API key.
    pub(crate) fn spawn_daemon_without_credentials(&self) -> Daemon {
        let mut command = self.miso_command();
        command.env_remove("OPENAI_API_KEY");
        self.spawn(command)
    }

    /// Starts `command`, one of this home's, as the Daemon.
    pub(crate) fn spawn(&self, mut command: Command) -> Daemon {
        let diagnostics = self.diagnostics();
        let stderr = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&diagnostics.0[0])
            .expect("open the daemon's stderr file");
        let child = command
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .expect("spawn miso daemon");
        Daemon { child, diagnostics }
    }

    /// A Client that waits for the daemon to listen, then says hello.
    pub(crate) fn client(&self) -> Conn {
        let mut conn = Conn::connect_when_up(&self.socket(), &self.diagnostics());
        conn.hello();
        conn
    }

    /// The Client Environment an `open` carries.
    fn client_env(&self) -> Value {
        json!({ "HOME": self.home, "SHELL": "/bin/sh" })
    }
}

/// A running `miso daemon`, killed when it drops so no test leaves one behind.
pub(crate) struct Daemon {
    child: Child,
    diagnostics: Diagnostics,
}

impl Daemon {
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Its exit status, if it has exited.
    pub(crate) fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("try_wait")
    }

    /// Waits for it to exit, up to `WAIT`.
    pub(crate) fn wait_exit(&mut self) -> ExitStatus {
        let diagnostics = self.diagnostics.clone();
        eventually_with("the daemon exits", Some(&diagnostics), || self.exited())
    }

    /// Stops it as a crash would: SIGTERM, which it does not drain for.
    pub(crate) fn terminate(&mut self) -> ExitStatus {
        self.signal(libc::SIGTERM)
    }

    /// Stops it as Ctrl-C does on a foreground Daemon.
    pub(crate) fn interrupt(&mut self) -> ExitStatus {
        self.signal(libc::SIGINT)
    }

    fn signal(&mut self, signal: i32) -> ExitStatus {
        // SAFETY: `kill` takes a pid and a signal number and touches no memory.
        let sent = unsafe { libc::kill(self.child.id() as i32, signal) };
        assert_eq!(sent, 0, "signal {signal}");
        self.wait_exit()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Stops a Daemon that a Client of `home` started, which is no child of the test and which no
/// other guard holds. Declare it before the Client, which would else start another, and after the
/// home it serves.
pub(crate) struct StopDaemon<'a>(pub(crate) &'a Home);

impl Drop for StopDaemon<'_> {
    fn drop(&mut self) {
        if UnixStream::connect(self.0.socket()).is_ok() {
            // Caught: this may run while a failed test unwinds.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.0.client().call("shutdown", json!({}))
            }));
        }
    }
}

/// Where a daemon's own account of itself goes: its stderr and its `miso.log`. A failed wait
/// quotes the tail of both.
#[derive(Clone)]
pub(crate) struct Diagnostics(Vec<PathBuf>);

impl Diagnostics {
    pub(crate) fn tail(&self) -> String {
        self.0
            .iter()
            .map(|path| {
                let text = std::fs::read_to_string(path).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let from = lines.len().saturating_sub(15);
                format!("--- {} ---\n{}", path.display(), lines[from..].join("\n"))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Polls `probe` until it returns `Some`, failing after `WAIT`.
pub(crate) fn eventually<T>(what: &str, probe: impl FnMut() -> Option<T>) -> T {
    eventually_with(what, None, probe)
}

/// `eventually`, quoting `diagnostics` when it times out.
pub(crate) fn eventually_with<T>(
    what: &str,
    diagnostics: Option<&Diagnostics>,
    mut probe: impl FnMut() -> Option<T>,
) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = probe() {
            return found;
        }
        assert!(
            started.elapsed() < WAIT,
            "timed out waiting for: {what}\n{}",
            diagnostics.map(Diagnostics::tail).unwrap_or_default()
        );
        std::thread::sleep(POLL);
    }
}

/// One connection to the daemon. Notifications that arrive while a response is awaited are kept
/// in `updates`, in order.
pub(crate) struct Conn {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    updates: VecDeque<Value>,
    /// Updates `wait_update` read past while looking for its match, kept for `updates_within`.
    skipped: Vec<Value>,
    /// The daemon's version, learned from `hello`.
    version: Option<String>,
}

pub(crate) type Response = Result<Value, Value>;

/// What a read of the socket found.
pub(crate) enum Arrival {
    /// One message.
    Message(Value),
    /// The Daemon closed the connection.
    Closed,
    /// Nothing came within the time given.
    Quiet,
}

impl Conn {
    pub(crate) fn connect(socket: &Path) -> io::Result<Self> {
        let writer = UnixStream::connect(socket)?;
        writer.set_read_timeout(Some(WAIT))?;
        let reader = BufReader::new(writer.try_clone()?);
        Ok(Self {
            writer,
            reader,
            updates: VecDeque::new(),
            skipped: Vec::new(),
            version: None,
        })
    }

    /// Connects once the daemon listens and answers. A connection the daemon closes unanswered
    /// (it was in the backlog when a daemon stopped, or bound but not yet serving) counts as not
    /// yet up: a probe `hello` must get a reply, and then the next attempt is made.
    pub(crate) fn connect_when_up(socket: &Path, diagnostics: &Diagnostics) -> Self {
        eventually_with("the daemon listens", Some(diagnostics), || {
            let mut conn = Self::connect(socket).ok()?;
            let probe = json!({ "jsonrpc": "2.0", "id": Uuid::new_v4(), "method": "hello",
                "params": { "version": "0.0.0+probe" } });
            writeln!(conn.writer, "{probe}").ok()?;
            let mut reply = String::new();
            (conn.reader.read_line(&mut reply).ok()? > 0).then_some(conn)
        })
    }

    fn send(&mut self, id: Uuid, method: &str, params: Value) {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_vec(&message).expect("serialise");
        line.push(b'\n');
        self.writer.write_all(&line).expect("write to the daemon");
    }

    /// macOS refuses with `EINVAL` once the daemon has closed its end; a read then returns at once,
    /// so it needs no timeout.
    fn set_read_timeout(&self, timeout: Duration) {
        match self.writer.set_read_timeout(Some(timeout)) {
            Err(error) if error.kind() != io::ErrorKind::InvalidInput => {
                panic!("read timeout: {error}")
            }
            _ => {}
        }
    }

    /// The next line, or `None` after `timeout` with nothing sent.
    fn read_within(&mut self, timeout: Duration) -> Option<Value> {
        self.set_read_timeout(timeout);
        let mut line = String::new();
        let read = self.reader.read_line(&mut line);
        self.set_read_timeout(WAIT);
        match read {
            Ok(0) => panic!("the daemon closed the connection"),
            Ok(_) => Some(serde_json::from_str(&line).expect("the daemon sends JSON")),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(error) => panic!("read from the daemon: {error}"),
        }
    }

    /// Sends one request under `id` and reads until its response; updates before it are kept.
    pub(crate) fn call_with(&mut self, id: Uuid, method: &str, params: Value) -> Response {
        self.send(id, method, params);
        loop {
            let message = self
                .read_within(WAIT)
                .unwrap_or_else(|| panic!("no response to {method}"));
            if message.get("method").is_some() {
                self.updates.push_back(message);
            } else if message["id"] == json!(id) {
                return match message.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(message["result"].clone()),
                };
            }
        }
    }

    pub(crate) fn call(&mut self, method: &str, params: Value) -> Response {
        self.call_with(Uuid::new_v4(), method, params)
    }

    /// Says hello as a build of version 0.0.0, which a daemon serves all the same. Returns its
    /// answer: the daemon's `version`, and `min_supported`.
    pub(crate) fn hello(&mut self) -> Value {
        let greeted = self
            .call(
                "hello",
                json!({ "version": "0.0.0+test", "min_supported": "0.0.0" }),
            )
            .expect("a daemon answers any hello");
        let hello = greeted["Hello"].clone();
        let version = hello["version"].as_str().expect("the daemon's version");
        self.version = Some(version.to_owned());
        hello
    }

    /// Opens `start` (`"New"`, `"Continue"` or `{"Resume":{"id":..}}`) from `home`'s workspace.
    pub(crate) fn open(&mut self, home: &Home, start: Value) -> Response {
        self.call(
            "open",
            json!({ "start": start, "cwd": home.workspace, "env": home.client_env() }),
        )
    }

    pub(crate) fn open_new(&mut self, home: &Home) -> Uuid {
        let opened = self.open(home, json!("New")).expect("open a new Session");
        session_id(&opened["Opened"]["session_id"])
    }

    pub(crate) fn open_resume(&mut self, home: &Home, id: Uuid) -> Response {
        self.open(home, json!({ "Resume": { "id": id } }))
    }

    /// Attaches to `id` and returns the Snapshot, with the turns `turns` then answers, as few as
    /// these Sessions have.
    pub(crate) fn attach(&mut self, id: Uuid) -> Value {
        let mut snapshot = self
            .call("attach", json!({ "session_id": id }))
            .expect("attach")["Snapshot"]
            .take();
        let range = json!({ "Last": { "n": 100 } });
        let reply = self
            .call("turns", json!({ "session_id": id, "range": range }))
            .expect("turns");
        let turns = reply["Turns"]["turns"].as_array().expect("turns");
        snapshot["session"]["turns"] = turns.iter().map(|turn| turn["Whole"].clone()).collect();
        snapshot
    }

    /// Waits until the Session is on disk. Its log is written in the background, so a daemon
    /// killed right after a turn starts may leave none. `sessions` reads what is on disk.
    pub(crate) fn wait_until_stored(&mut self, id: Uuid) {
        eventually("the Session is on disk", || {
            let listed = self.call("sessions", json!({})).expect("sessions");
            listed["Sessions"]
                .as_array()
                .expect("a list of Sessions")
                .iter()
                .any(|entry| entry["id"] == json!(id))
                .then_some(())
        });
    }

    /// Sends `action` to the Session and returns the `Reply`.
    pub(crate) fn request(&mut self, id: Uuid, action: Value) -> Value {
        let result = self
            .call("request", json!({ "session_id": id, "action": action }))
            .expect("request");
        result["Reply"].clone()
    }

    /// Asks the Daemon to stop deliberately and reads its answer: how many live roots have work
    /// that loading them would carry on.
    pub(crate) fn stop_deliberately(&mut self) -> usize {
        let answer = self
            .call("shutdown", json!({ "deliberate": true }))
            .expect("a deliberate stop is answered");
        answer["Stopping"]["unfinished"]
            .as_u64()
            .unwrap_or_else(|| panic!("a deliberate stop is answered with a count, got {answer}"))
            as usize
    }

    /// The next message, or `Closed` when the Daemon has closed the connection, or `Quiet` when
    /// `timeout` passed with nothing.
    pub(crate) fn next_within(&mut self, timeout: Duration) -> Arrival {
        self.set_read_timeout(timeout);
        let mut line = String::new();
        let read = self.reader.read_line(&mut line);
        self.set_read_timeout(WAIT);
        match read {
            Ok(0) => Arrival::Closed,
            Ok(_) => Arrival::Message(serde_json::from_str(&line).expect("the daemon sends JSON")),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Arrival::Quiet
            }
            // A connection the Daemon ended that this platform reports as an error on read.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
                ) =>
            {
                Arrival::Closed
            }
            Err(error) => panic!("read from the daemon: {error}"),
        }
    }

    /// Whether the Daemon has closed the connection within `quiet`, reading whatever it sends
    /// first: the notice of a deliberate stop arrives before the close.
    pub(crate) fn closed_within(&mut self, quiet: Duration) -> bool {
        let deadline = Instant::now() + quiet;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next_within(left) {
                Arrival::Message(_) => {}
                Arrival::Closed => return true,
                Arrival::Quiet => return false,
            }
        }
    }

    pub(crate) fn submit(&mut self, id: Uuid, text: &str) -> Value {
        self.request(
            id,
            json!({ "SubmitComposer": { "submission_id": Uuid::new_v4(), "text": text } }),
        )
    }

    /// The next update for which `matches` holds, reading as many as it takes.
    pub(crate) fn wait_update(&mut self, mut matches: impl FnMut(&Value) -> bool) -> Value {
        loop {
            let update = match self.updates.pop_front() {
                Some(update) => update,
                None => self
                    .read_within(WAIT)
                    .expect("timed out waiting for an update"),
            };
            if update["method"] != json!("session/update") {
                continue;
            }
            if matches(&update["params"]) {
                return update["params"].clone();
            }
            self.skipped.push(update);
        }
    }

    /// Drops the updates read so far, so a later check sees only what comes after this point.
    pub(crate) fn forget_updates(&mut self) {
        self.skipped.clear();
        self.updates.clear();
    }

    /// Every update that arrives within `quiet`, plus any already read, including those
    /// `wait_update` read past.
    pub(crate) fn updates_within(&mut self, quiet: Duration) -> Vec<Value> {
        let mut seen = std::mem::take(&mut self.skipped);
        seen.extend(self.updates.drain(..));
        while let Some(message) = self.read_within(quiet) {
            seen.push(message);
        }
        seen.into_iter().map(|m| m["params"].clone()).collect()
    }
}

pub(crate) fn session_id(value: &Value) -> Uuid {
    serde_json::from_value(value.clone()).expect("a Session id")
}

/// A local proxy that accepts connections and never answers them. The daemon's provider call
/// goes to it through `HTTPS_PROXY`, so the call hangs and its turn stays in flight, with no
/// model and no network.
pub(crate) struct HungProxy {
    port: u16,
    connections: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl HungProxy {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the proxy");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("address").port();
        let connections = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let accepting = {
            let (connections, stop) = (connections.clone(), stop.clone());
            std::thread::spawn(move || {
                // Held open until the proxy stops, so no call ever sees the connection end.
                let mut held: Vec<TcpStream> = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            held.push(stream);
                            connections.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(_) => std::thread::sleep(POLL),
                    }
                }
            })
        };
        Self {
            port,
            connections,
            stop,
            accepting: Some(accepting),
        }
    }

    /// Where a daemon's provider calls are pointed.
    pub(crate) fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub(crate) fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    pub(crate) fn wait_for_connections(&self, count: usize) {
        eventually("the daemon's provider call reaches the proxy", || {
            (self.connections() >= count).then_some(())
        });
    }
}

impl Drop for HungProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}
