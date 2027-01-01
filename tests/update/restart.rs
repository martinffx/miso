//! The Daemon restarts itself onto an installed release (US-1) on the real binary: a copy of
//! `miso` updates itself from a fake release server.
//!
//! The release's `miso` is a script that runs the debug binary as 0.3.0.

use super::*;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A command that runs until the workspace has a `release` file, and then says it ended.
const BLOCKED: &str = "while [ ! -f release ]; do sleep 0.01; done; echo > finished";
/// An install runs a file it has just written, which a system may check first. The tests here
/// queue behind each other for that.
pub(super) const INSTALL_WAIT: Duration = Duration::from_secs(90);
/// Several looks of the Daemon, which takes one each second.
const SEVERAL_LOOKS: Duration = Duration::from_millis(2500);

/// A home with an installed copy of `miso` 0.2.0, and 0.3.0 published.
pub(super) struct Published {
    pub(super) home: Home,
    pub(super) path: PathBuf,
    url: String,
    /// The paths the release server was asked for.
    pub(super) asked: Arc<Mutex<Vec<String>>>,
    /// While a test holds this, the release server answers nothing.
    pub(super) gate: Arc<Mutex<()>>,
}

impl Published {
    pub(super) fn new() -> Self {
        let home = Home::new();
        let path = home.scratch().join("miso");
        super::install(&home, &path);
        let release = home.scratch().join("release");
        std::fs::create_dir(&release).expect("create a directory");
        write_script(
            &release.join("miso"),
            &format!(
                "MISO_TEST_BUILD=0.3.0 exec '{}' \"$@\"",
                env!("CARGO_BIN_EXE_miso")
            ),
        );
        let (asked, gate) = (Arc::default(), Arc::default());
        let url = serve(&release, Arc::clone(&asked), Arc::clone(&gate));
        Self {
            home,
            path,
            url,
            asked,
            gate,
        }
    }

    pub(super) fn command(&self) -> Command {
        let mut command = self.home.command_for(&self.path);
        command
            .env("MISO_TEST_BUILD", "0.2.0")
            .env("MISO_TEST_RELEASES", &self.url)
            .env("NO_PROXY", "127.0.0.1");
        command
    }

    /// The Daemon, and a Client that only listens for what it is told.
    pub(super) fn start(&self) -> (harness::Daemon, Conn) {
        let daemon = self.home.spawn(self.command());
        let mut watcher = self.home.client();
        let id = watcher.open_new(&self.home);
        watcher.attach(id);
        (daemon, watcher)
    }

    /// Installs 0.3.0, as a user who agrees to it does.
    fn install(&self, watcher: &mut Conn) {
        let mut conn = self.home.client();
        conn.call("update", json!({ "action": "check" }))
            .expect("check");
        conn.call("update", json!({ "action": "install" }))
            .expect("install");
        loop {
            let Arrival::Message(message) = watcher.next_within(INSTALL_WAIT) else {
                panic!("the release was never installed");
            };
            if message["method"] == "update/status" {
                assert_ne!(message["params"]["state"], "failed", "{message}");
                if message["params"]["state"] == "installed" {
                    break;
                }
            }
        }
    }

    /// A Client of the Daemon that serves now.
    pub(super) fn reconnect(&self) -> (Conn, Value) {
        let mut conn = Conn::connect_when_up(&self.home.socket(), &self.home.diagnostics());
        let hello = conn.hello();
        (conn, hello["version"].clone())
    }

    /// The Daemon's `miso.log`, of both images.
    fn log(&self) -> String {
        let state = self.home.socket();
        let root = state.ancestors().nth(3).expect("the home's root");
        std::fs::read_to_string(root.join("state/miso/miso.log")).expect("the log")
    }
}

/// A release server for `release/miso` as 0.3.0, for as long as the test runs.
fn serve(release: &Path, asked: Arc<Mutex<Vec<String>>>, gate: Arc<Mutex<()>>) -> String {
    let archive = release.join("miso.tar.gz");
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(release)
        .arg("miso")
        .status()
        .expect("tar");
    assert!(packed.success());
    let checksum = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&archive)
        .output()
        .expect("shasum");
    assert!(checksum.status.success());
    let archive = std::fs::read(archive).expect("the archive");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let latest = format!("{url}/releases/tag/v0.3.0");
    std::thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            answer(stream, &latest, &archive, &checksum.stdout, |path| {
                let mut asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
                asked.push(path.into());
                drop(asked);
                drop(gate.lock().unwrap_or_else(PoisonError::into_inner));
            });
        }
    });
    url
}

/// Answers one request, once `asked` has returned for its path.
pub(super) fn answer(
    mut stream: TcpStream,
    latest: &str,
    archive: &[u8],
    checksum: &[u8],
    asked: impl FnOnce(&str),
) {
    let mut request = BufReader::new(stream.try_clone().expect("clone"));
    let mut first = String::new();
    let _ = request.read_line(&mut first);
    let mut header = String::new();
    while request.read_line(&mut header).is_ok_and(|read| read > 2) {
        header.clear();
    }
    let path = first.split(' ').nth(1).unwrap_or_default();
    asked(path);
    let (status, body) = match path {
        "/latest" => (format!("302 Found\r\nLocation: {latest}"), &[][..]),
        "/download/v0.3.0/miso-test.tar.gz" => ("200 OK".into(), archive),
        "/download/v0.3.0/miso-test.tar.gz.sha256" => ("200 OK".into(), checksum),
        _ => ("404 Not Found".into(), &[][..]),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// A Session with `BLOCKED` running in it.
struct Running {
    conn: Conn,
    id: uuid::Uuid,
    turn: Value,
}

fn run_a_command(published: &Published) -> Running {
    let mut conn = published.home.client();
    let id = conn.open_new(&published.home);
    conn.attach(id);
    let reply = conn.request(
        id,
        json!({ "SubmitShell": { "submission_id": uuid::Uuid::new_v4(), "command": BLOCKED } }),
    );
    assert!(reply.get("Accepted").is_some(), "{reply}");
    let turn = conn.attach(id)["session"]["turns"][0]["User"]["id"].clone();
    Running { conn, id, turn }
}

/// Lets `BLOCKED` end, and stops the model call that follows it: the provider here never
/// answers, and until it does the prompt is still being accepted.
fn let_the_command_end(published: &Published, running: &mut Running) {
    std::fs::write(published.home.workspace.join("release"), "").expect("release");
    harness::eventually("the command ends", || {
        published
            .home
            .workspace
            .join("finished")
            .exists()
            .then_some(())
    });
    published.home.proxy.wait_for_connections(1);
    let cancel = json!({ "Cancel": { "turn_id": running.turn } });
    let reply = running.conn.request(running.id, cancel);
    assert!(reply.get("Accepted").is_some(), "{reply}");
    assert!(reply.get("Accepted").is_some(), "{reply}");
}

#[test]
fn the_daemon_waits_for_a_shell_command_to_end_and_then_moves_to_the_new_build() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let (mut daemon, mut watcher) = published.start();
    let mut running = run_a_command(&published);
    published.install(&mut watcher);

    assert!(
        !running.conn.closed_within(SEVERAL_LOOKS),
        "the daemon restarted while a command ran"
    );
    let_the_command_end(&published, &mut running);

    assert!(running.conn.closed_within(WAIT), "{}", published.log());
    let (_conn, version) = published.reconnect();
    assert_eq!(version, "0.3.0");
    assert!(daemon.exited().is_none(), "the same process goes on");
    let listening = format!("daemon listening pid={}", daemon.pid());
    let log = published.log();
    assert_eq!(log.matches(&listening).count(), 2, "{log}");
}

/// The scripted `claude`, which begins its first answer and never ends it. A provider that says
/// nothing would not do: until it answers, the prompt is still being accepted.
#[test]
fn a_cut_off_turn_continues_on_the_new_build() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let scripts = published.home.scratch();
    let begun = [
        json!({ "type": "message_start", "message": { "usage": {} } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": "partial" } }),
    ]
    .map(|event| json!({ "type": "stream_event", "event": event }).to_string() + "\n");
    std::fs::write(scripts.join("reply-1"), begun.concat()).expect("queue a reply");
    let fake = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/crates/provider/claude/src/claude_agent/fake_claude/bin"
    );
    let path = format!("{fake}:/usr/bin:/bin");
    let mut command = published.command();
    // The login shell of the restarted Daemon must not find a real `claude`: failing, it leaves
    // the work until the Session is opened, with the environment given here.
    command
        .env("MISO_MODEL", "claude-agent/haiku")
        .env("SHELL", "/usr/bin/false");
    let open = |client: &mut Conn, start: Value| {
        let env = json!({ "HOME": scripts, "SHELL": "/bin/sh", "PATH": path, "FAKE_DIR": scripts });
        let cwd = &published.home.workspace;
        client
            .call("open", json!({ "start": start, "cwd": cwd, "env": env }))
            .expect("open")
    };
    let _daemon = published.home.spawn(command);
    let mut watcher = published.home.client();
    let idle = watcher.open_new(&published.home);
    watcher.attach(idle);

    let mut client = published.home.client();
    let opened = open(&mut client, json!("New"));
    let id = harness::session_id(&opened["Opened"]["session_id"]);
    client.submit(id, "update marker");
    harness::eventually("the answer begins", || {
        let turns = client.attach(id)["session"]["turns"].to_string();
        turns.contains("partial").then_some(())
    });
    client.wait_until_stored(id);

    published.install(&mut watcher);

    assert!(client.closed_within(WAIT), "{}", published.log());
    let (mut client, version) = published.reconnect();
    assert_eq!(version, "0.3.0");
    open(&mut client, json!({ "Resume": { "id": id } }));
    harness::eventually("claude is asked again", || {
        scripts.join("claimed-turn-2").exists().then_some(())
    });
    let snapshot = client.attach(id);
    let turns = snapshot["session"]["turns"].as_array().expect("turns");
    let prompts = turns.iter().filter(|turn| turn.get("User").is_some());
    assert_eq!(prompts.count(), 1, "{turns:?}");
}

#[test]
fn a_failed_exec_exits() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let (mut daemon, mut watcher) = published.start();
    let mut running = run_a_command(&published);
    published.install(&mut watcher);

    let unrunnable = std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(&published.path, unrunnable).expect("chmod");
    let_the_command_end(&published, &mut running);

    assert_eq!(daemon.wait_exit().code(), Some(1));
    let log = published.log();
    assert!(log.contains("did not start"), "{log}");
}

#[test]
fn a_miso_stop_while_an_update_waits_wins_and_the_next_start_runs_the_new_build() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let (mut daemon, mut watcher) = published.start();
    let mut running = run_a_command(&published);
    published.install(&mut watcher);

    running.conn.stop_deliberately();

    assert_eq!(daemon.wait_exit().code(), Some(128 + libc::SIGTERM));
    let _next = published.home.spawn(published.command());
    let (_conn, version) = published.reconnect();
    assert_eq!(version, "0.3.0");
}

#[test]
fn exactly_one_daemon_remains_when_a_client_starts_one_as_the_daemon_restarts() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let (mut daemon, mut watcher) = published.start();
    published.install(&mut watcher);
    assert!(watcher.closed_within(WAIT), "{}", published.log());

    // As a Client that finds nothing listening does.
    let mut other = published.home.spawn(published.command());

    harness::eventually("one of the two exits", || {
        (daemon.exited().is_some() || other.exited().is_some()).then_some(())
    });
    let (_conn, version) = published.reconnect();
    assert_eq!(version, "0.3.0");
    let quiet = Instant::now() + Duration::from_secs(1);
    while Instant::now() < quiet {
        assert!(daemon.exited().is_none() || other.exited().is_none());
        std::thread::sleep(Duration::from_millis(50));
    }
}
