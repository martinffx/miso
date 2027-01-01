//! What updating Miso in place rests on (`docs/specs/2027-01-01-autoupdate/design.md`), on the
//! real `miso` binary: which build it says it is, the recorded path it starts a Daemon from, and
//! exec, by which a Daemon and a TUI replace themselves.
//!
//! The exec proofs run this test binary again in a child role, as a process that stands for the
//! Daemon or the TUI, and that process execs itself.

#[path = "update/command.rs"]
mod command;
#[path = "update/flow.rs"]
mod flow;
#[allow(dead_code, reason = "shared with tests/daemon.rs, which uses the rest")]
#[path = "daemon/harness.rs"]
mod harness;
#[path = "update/pty.rs"]
mod pty;
#[path = "update/relaunch.rs"]
mod relaunch;
#[path = "update/restart.rs"]
mod restart;

use harness::{Arrival, Conn, Home, StopDaemon, WAIT};
use miso_core::test_support::write_script;
use pty::Pty;
use ratatui::crossterm::event::{self, Event, KeyCode};
use ratatui::crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

/// `miso --version` as a build told `test_build`, or as built.
fn version_output(test_build: Option<&str>) -> std::process::Output {
    let home = Home::new();
    let mut command = home.miso_command();
    if let Some(test_build) = test_build {
        command.env("MISO_TEST_BUILD", test_build);
    }
    command.arg("--version").output().expect("run miso")
}

#[test]
fn a_build_without_the_release_marker_says_it_is_from_source() {
    let output = version_output(None);

    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("miso {} (source)\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.status.success());
}

#[test]
fn a_test_build_is_a_release_of_the_version_it_is_told() {
    let output = version_output(Some("0.3.0+abc"));

    assert_eq!(String::from_utf8_lossy(&output.stdout), "miso 0.3.0\n");
}

#[test]
fn a_malformed_test_build_is_an_error() {
    for malformed in ["", "newest"] {
        let output = version_output(Some(malformed));

        assert!(!output.status.success(), "{malformed:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("MISO_TEST_BUILD"), "{stderr}");
    }
}

#[test]
fn a_daemon_of_a_test_build_says_its_version_in_hello() {
    let home = Home::new();
    let mut command = home.miso_command();
    command.env("MISO_TEST_BUILD", "0.3.0+abc");
    let _daemon = home.spawn(command);

    let mut conn = Conn::connect_when_up(&home.socket(), &home.diagnostics());

    assert_eq!(conn.hello()["version"], json!("0.3.0+abc"));
}

/// The lines `source` writes, so that each read can time out.
fn lines_of(source: impl Read + Send + 'static) -> Receiver<String> {
    let (sent, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(source).lines().map_while(Result::ok) {
            if sent.send(line).is_err() {
                break;
            }
        }
    });
    lines
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Installs `miso` at `to` as a hard link: a system that checks a new executable before its first
/// run has checked this one. An install renames over the link and never writes to the file. On
/// another filesystem it is a copy, made with `cp`, so that no test thread ever holds it open for
/// writing: a process another test forks meanwhile would inherit that and make running the copy
/// fail (`ETXTBSY`).
fn install(home: &Home, to: &Path) {
    let miso = env!("CARGO_BIN_EXE_miso");
    if std::fs::hard_link(miso, to).is_err() {
        let copied = Command::new("cp").arg(miso).arg(to).status().expect("cp");
        assert!(copied.success());
    }
    let first = home.command_for(to).arg("--version").output();
    assert!(first.expect("run it").status.success());
}

/// On Linux `current_exe()` reads `miso (deleted)` once the file is replaced, so a launcher that
/// asked then could not start a Daemon.
#[test]
fn the_launcher_starts_a_daemon_after_its_file_was_replaced() {
    let home = Home::new();
    let _stop = StopDaemon(&home);
    let installed = home.scratch().join("miso");
    install(&home, &installed);
    let mut acp = KillOnDrop(
        home.command_for(&installed)
            .arg("acp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn miso acp"),
    );
    let mut stdin = acp.0.stdin.take().expect("stdin");
    let stdout = lines_of(acp.0.stdout.take().expect("stdout"));
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        let call = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(stdin, "{call}").expect("write to miso acp");
        loop {
            let line = stdout.recv_timeout(WAIT).expect("an answer from miso acp");
            let answer: Value = serde_json::from_str(&line).expect("JSON");
            if answer["id"] == json!(id) {
                return answer;
            }
        }
    };
    ask(
        1,
        "initialize",
        json!({ "protocolVersion": 1, "clientCapabilities": {} }),
    );

    // Replaced by rename, as an update does, here by a script that marks that it ran.
    let ran = home.scratch().join("ran");
    let next = home.scratch().join("miso.new");
    write_script(
        &next,
        &format!(
            "touch '{}'\nexec '{}' \"$@\"",
            ran.display(),
            env!("CARGO_BIN_EXE_miso")
        ),
    );
    std::fs::rename(&next, &installed).expect("replace miso");
    // A system may check a new executable before its first run, for longer than a Daemon has to
    // start. Run it once here, so the launcher does not wait on that.
    let first = home.command_for(&installed).arg("--version").output();
    assert!(first.expect("run it").status.success());
    std::fs::remove_file(&ran).expect("the marker");
    // The first call that needs a Daemon starts one.
    let answer = ask(2, "session/list", json!({}));

    assert!(answer["result"]["sessions"].is_array(), "{answer}");
    assert!(ran.exists(), "the file now at the path was started");
}

#[test]
fn the_harness_drives_the_real_tui() {
    let home = Home::new();
    let _stop = StopDaemon(&home);
    let mut command = home.miso_command();
    command.env("TERM", "xterm-256color");
    let mut tui = Pty::spawn(command);

    tui.wait_for("\x1b[?1049h");
    // A new folder is asked about first: wait for the whole of that frame, then close the prompt.
    tui.wait_for("Trust this folder?");
    tui.wait_for("code mode");
    tui.type_in("\x1b");
    // The Composer takes the keys again once it is redrawn.
    tui.wait_for(">");
    tui.type_in("/exit\r");

    assert!(tui.wait_exit().success());
    tui.wait_for("\x1b[?1049l");
}

// The exec proofs.

/// `old` before the exec and `new` after it. Unset, a child role does nothing, so that running the
/// ignored tests by hand touches no real Daemon.
const ROLE: &str = "MISO_EXEC_PROOF";
/// What the old image found, for the new one to compare with.
const FDS: &str = "MISO_EXEC_FDS";
const IGNORED: &str = "MISO_EXEC_IGNORED";

/// This test binary, running only the child role `name`.
fn child_role(name: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("the test binary"));
    command
        .args(["--ignored", "--exact", "--nocapture", "--quiet", name])
        .env(ROLE, "old");
    command
}

/// Replaces this process with the same test in the `new` role. Returns only if that failed.
fn exec_as_new(fds: &[i32], ignored: &[i32]) -> std::io::Error {
    Command::new(std::env::current_exe().expect("the test binary"))
        .args(std::env::args_os().skip(1))
        .env(ROLE, "new")
        .env(FDS, format!("{fds:?}"))
        .env(IGNORED, format!("{ignored:?}"))
        .exec()
}

/// Past the terminal's raw mode and libtest's capture, marked apart from libtest's own output.
fn say(text: &str) {
    let mut out = std::io::stdout();
    write!(out, "\r\n@{text}@\r\n").expect("write");
    out.flush().expect("flush");
}

/// The descriptors open beyond stdio.
fn open_fds() -> Vec<i32> {
    // SAFETY: `F_GETFD` only reads, and fails on a number that is not open.
    (3..1024)
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } != -1)
        .collect()
}

const SIGNALS: [i32; 5] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGPIPE,
    libc::SIGTERM,
    libc::SIGWINCH,
];

fn disposition(signal: i32) -> libc::sighandler_t {
    // SAFETY: a null new action only reads the current one into `action`.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut action), 0);
        action.sa_sigaction
    }
}

fn ignored() -> Vec<i32> {
    SIGNALS
        .into_iter()
        .filter(|signal| disposition(*signal) == libc::SIG_IGN)
        .collect()
}

fn blocked() -> Vec<i32> {
    // SAFETY: a null new set only reads the current mask into `mask`.
    unsafe {
        let mut mask: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut mask);
        SIGNALS
            .into_iter()
            .filter(|signal| libc::sigismember(&mask, *signal) == 1)
            .collect()
    }
}

/// The new image's signals and descriptors are as the old one started with.
fn check_inherited() {
    let old_fds = std::env::var(FDS).expect("the old image's descriptors");
    let new_fds = open_fds();
    assert!(
        new_fds.iter().all(|fd| old_fds
            .trim_matches(['[', ']'])
            .split(", ")
            .any(|old| old == fd.to_string())),
        "leaked: {new_fds:?}, at the start: {old_fds}"
    );
    assert_eq!(blocked(), Vec::<i32>::new(), "no signal is blocked");
    assert_eq!(
        format!("{:?}", ignored()),
        std::env::var(IGNORED).expect("the old image's ignored signals")
    );
}

#[test]
#[ignore = "run by a_daemon_like_process_replaces_itself_by_exec, in its own process"]
fn daemon_like_child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let (fds, ignored) = (open_fds(), ignored());
    if role == "new" {
        check_inherited();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        use tokio::io::AsyncWriteExt as _;
        use tokio::signal::unix::{SignalKind, signal};

        let lock = miso_daemon::acquire_lock().expect("take the instance lock");
        let socket = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").expect("set by the test"))
            .join("miso/daemon.sock");
        // As a Daemon does: the lock is held, so nothing serves what is there.
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind the socket");
        let _terminate = signal(SignalKind::terminate()).expect("a signal handler");
        let _interrupt = signal(SignalKind::interrupt()).expect("a signal handler");
        if role == "old" {
            // A thread that is still blocked when the exec comes.
            tokio::task::spawn_blocking(|| std::thread::sleep(WAIT * 2));
        }
        say(&format!("{role} listening {}", std::process::id()));
        let (mut client, _) = listener.accept().await.expect("a client");
        client.write_all(role.as_bytes()).await.expect("answer");
        if role == "old" {
            // A failed exec returns with SIGPIPE already reset: std does that before it execs.
            // A process that carries on must ignore it again, or a write to a gone peer kills it.
            let failed = Command::new("/nonexistent/miso").exec();
            assert_eq!(failed.kind(), std::io::ErrorKind::NotFound);
            assert_eq!(disposition(libc::SIGPIPE), libc::SIG_DFL);
            // SAFETY: ignoring a signal installs no handler.
            unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
            // With the lock held, the socket bound and the client connected.
            let error = exec_as_new(&fds, &ignored);
            panic!("exec: {error}");
        }
        drop(lock);
    });
}

/// The process id in `@<role> <what> <pid>@`, once the child says it.
fn said(lines: &Receiver<String>, what: &str) -> u32 {
    loop {
        let line = lines
            .recv_timeout(WAIT)
            .unwrap_or_else(|error| panic!("the child never said {what:?}: {error}"));
        if let Some(pid) = line.strip_prefix(&format!("@{what} ")) {
            return pid.trim_end_matches('@').parse().expect("a pid");
        }
    }
}

#[test]
fn a_daemon_like_process_replaces_itself_by_exec() {
    let home = Home::new();
    let run = home
        .socket()
        .parent()
        .expect("miso")
        .parent()
        .expect("run")
        .to_owned();
    let mut child = KillOnDrop(
        child_role("daemon_like_child")
            .env("XDG_RUNTIME_DIR", &run)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn the child"),
    );
    let lines = lines_of(child.0.stdout.take().expect("stdout"));
    let connect = || {
        let stream = UnixStream::connect(home.socket()).expect("connect");
        stream.set_read_timeout(Some(WAIT)).expect("a timeout");
        stream
    };

    assert_eq!(said(&lines, "old listening"), child.0.id());
    let mut old = String::new();
    // Ends when the exec closes the old image's end.
    connect()
        .read_to_string(&mut old)
        .expect("the old image answers, then closes");
    assert_eq!(old, "old");

    assert_eq!(
        said(&lines, "new listening"),
        child.0.id(),
        "the same process"
    );
    let mut new = String::new();
    connect()
        .read_to_string(&mut new)
        .expect("the new image serves");
    assert_eq!(new, "new");
    assert!(child.0.wait().expect("wait").success());
}

/// Whether the terminal is as a shell leaves it: lines are edited and echoed.
fn cooked() -> bool {
    // SAFETY: `tcgetattr` fills `modes` for the open stdin.
    let modes = unsafe {
        let mut modes: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(0, &mut modes), 0);
        modes
    };
    let both = libc::ICANON | libc::ECHO;
    modes.c_lflag & both == both
}

#[test]
#[ignore = "run by a_tui_replaces_itself_by_exec, on its own terminal"]
fn tui_child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let (fds, ignored) = (open_fds(), ignored());
    if role == "new" {
        check_inherited();
    }
    say(&format!("{role} cooked={}", cooked()));
    terminal::enable_raw_mode().expect("raw mode");
    ratatui::crossterm::execute!(std::io::stdout(), EnterAlternateScreen).expect("enter");
    let (sent, keys) = channel();
    // Blocked in a read of the terminal, as the UI's input thread is, when the exec comes.
    std::thread::spawn(move || {
        while let Ok(read) = event::read() {
            if let Event::Key(key) = read
                && let KeyCode::Char(typed) = key.code
                && sent.send(typed).is_err()
            {
                break;
            }
        }
    });
    say(&format!("{role} ready {}", std::process::id()));
    let mut typed = String::new();
    while !typed.ends_with('.') {
        typed.push(keys.recv_timeout(WAIT).expect("a key"));
    }
    say(&format!("{role} read {typed}"));
    // The reader goes back to its read, which nothing here waits to see.
    std::thread::sleep(std::time::Duration::from_millis(100));
    ratatui::crossterm::execute!(std::io::stdout(), LeaveAlternateScreen).expect("leave");
    terminal::disable_raw_mode().expect("cooked mode");
    if role == "old" {
        let error = exec_as_new(&fds, &ignored);
        panic!("exec: {error}");
    }
}

#[test]
fn a_tui_replaces_itself_by_exec() {
    let mut tui = Pty::spawn(child_role("tui_child"));
    let ready = |role: &str, pid: u32| format!("@{role} ready {pid}@");
    let pid = tui.pid();

    tui.wait_for("@old cooked=true@");
    tui.wait_for(&ready("old", pid));
    tui.type_in("ab.");
    tui.wait_for("@old read ab.@");

    // The same process, on a terminal the old image gave back.
    let between = tui.wait_for("@new cooked=true@");
    assert!(between.contains("\x1b[?1049l"), "{between:?}");
    tui.wait_for(&ready("new", pid));
    tui.type_in("cd.");
    tui.wait_for("@new read cd.@");
    assert!(tui.wait_exit().success());
}

/// A Daemon of `test_build`, or of this source build, with a Client attached to a new Session
/// and told the status of the Self-Update.
fn attached_daemon(home: &Home, test_build: Option<&str>) -> (harness::Daemon, Conn) {
    let mut command = home.miso_command();
    if let Some(test_build) = test_build {
        command.env("MISO_TEST_BUILD", test_build);
    }
    let daemon = home.spawn(command);
    let mut conn = home.client();
    let id = conn.open_new(home);
    // Not `attach`: the status can arrive before the turns it then asks for.
    conn.call("attach", json!({ "session_id": id }))
        .expect("attach");
    let Arrival::Message(status) = conn.next_within(WAIT) else {
        panic!("no status after attach");
    };
    assert_eq!(status["method"], "update/status", "{status}");
    assert_eq!(status["params"], json!({ "state": "current" }));
    (daemon, conn)
}

#[test]
fn a_test_build_never_asks_the_real_release_server() {
    let home = Home::new();
    let (_daemon, mut conn) = attached_daemon(&home, Some("0.3.0"));

    let refused = conn
        .call("update", json!({ "action": "check" }))
        .expect_err("there is nowhere to ask");

    let reason = refused.to_string();
    assert!(reason.contains("the download failed"), "{reason}");
    assert_eq!(home.proxy.connections(), 0);
}

#[test]
fn a_daemon_of_a_source_build_says_it_cannot_update() {
    let home = Home::new();
    let (_daemon, mut conn) = attached_daemon(&home, None);

    let refused = conn
        .call("update", json!({ "action": "check" }))
        .expect_err("a source build never checks");

    assert!(
        refused.to_string().contains("built from source"),
        "{refused}"
    );
}
