//! `miso -p` as the real binary: arguments, input, exit codes, signals, and what it leaves behind.
//!
//! `miso.toml` takes only https URLs, so no local HTTP server can be the model. Answers come from
//! the scripted `claude` of `miso-provider-claude`; a call that must stay in flight goes to the
//! harness's `HungProxy`.

#[allow(dead_code, reason = "shared with tests/daemon.rs, which uses the rest")]
#[path = "daemon/harness.rs"]
mod harness;

use harness::{Home, StopDaemon, eventually};
use serde_json::{Value, json};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

const FAKE_CLAUDE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/crates/provider/claude/src/claude_agent/fake_claude/bin"
);

/// A running `miso -p`, killed when it drops. Its stderr is a file, so nothing waits on it.
struct Print {
    child: Child,
    stderr: PathBuf,
}

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Print {
    fn spawn(home: &Home, command: &mut Command) -> Self {
        let stderr = home.scratch().join("print.stderr");
        let child = command
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&stderr).expect("create the stderr file"))
            .spawn()
            .expect("spawn miso -p");
        Self { child, stderr }
    }

    fn signal(&self, signal: i32) {
        // SAFETY: `kill` takes a pid and a signal number and touches no memory. The child has not
        // been waited for, so the pid is still its own.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("try_wait")
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr).expect("read stderr")
    }

    /// Waits for the exit. For answers that fit the pipe: stdout is read only afterwards.
    fn output(mut self) -> Output {
        let status = eventually("miso -p exits", || self.exited());
        let mut stdout = String::new();
        if let Some(mut pipe) = self.child.stdout.take() {
            pipe.read_to_string(&mut stdout).expect("read stdout");
        }
        Output {
            code: status.code(),
            stdout,
            stderr: self.stderr(),
        }
    }
}

impl Drop for Print {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `miso` with `args` and an empty stdin.
fn miso(home: &Home, args: &[&str]) -> Command {
    let mut command = home.miso_command();
    command.args(args).stdin(Stdio::null());
    command
}

fn run(home: &Home, args: &[&str]) -> Output {
    Print::spawn(home, &mut miso(home, args)).output()
}

fn run_piped(home: &Home, args: &[&str], input: &[u8]) -> Output {
    let file = home.scratch().join("stdin");
    std::fs::write(&file, input).expect("write stdin");
    let stdin = std::fs::File::open(file).expect("open stdin");
    Print::spawn(home, miso(home, args).stdin(stdin)).output()
}

/// A socket where the Daemon's would be, which nobody may connect to.
struct Untouched(UnixListener);

impl Untouched {
    fn new(home: &Home) -> Self {
        let socket = home.socket();
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(socket.parent().expect("a parent"))
            .expect("create the runtime directory");
        let listener = UnixListener::bind(socket).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        Self(listener)
    }

    fn assert(&self, home: &Home) {
        let error = self.0.accept().expect_err("nothing connected");
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(home.proxy.connections(), 0);
    }
}

fn assert_no_lock_or_socket(home: &Home) {
    let socket = home.socket();
    assert!(!socket.exists());
    assert!(!socket.with_file_name("daemon.lock").exists());
}

/// Queues `text` as the scripted `claude`'s answer to its `turn`-th turn.
fn claude_says(home: &Home, turn: usize, text: &str) {
    let event = |event: Value| json!({ "type": "stream_event", "event": event });
    let lines = [
        event(json!({ "type": "message_start", "message": { "usage": {} } })),
        event(json!({ "type": "content_block_start", "index": 0,
            "content_block": { "type": "text" } })),
        event(json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": text } })),
        event(json!({ "type": "content_block_stop", "index": 0 })),
        event(json!({ "type": "message_stop" })),
        json!({ "type": "result", "is_error": false }),
    ];
    let lines: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(home.scratch().join(format!("reply-{turn}")), lines).expect("queue a reply");
}

/// `miso` on the scripted `claude`.
fn on_claude(home: &Home, args: &[&str]) -> Command {
    let mut command = miso(home, args);
    command
        .env("MISO_MODEL", "claude-agent/haiku")
        .env("PATH", format!("{FAKE_CLAUDE}:/usr/bin:/bin"))
        .env("FAKE_DIR", home.scratch());
    command
}

/// What the scripted `claude` was given over all of its starts.
fn claude_was_given(home: &Home) -> String {
    (1..)
        .map_while(|n| {
            let file = home.scratch().join(format!("start-{n}")).join("stdin");
            std::fs::read_to_string(file).ok()
        })
        .collect()
}

fn assert_claude_is_gone(home: &Home) {
    let file = home.scratch().join("start-1").join("pid");
    let pid: i32 = std::fs::read_to_string(file)
        .expect("claude started")
        .trim()
        .parse()
        .expect("a pid");
    eventually("claude is gone", || {
        // SAFETY: signal 0 only checks that the process exists.
        (unsafe { libc::kill(pid, 0) } != 0).then_some(())
    });
}

/// The Session named by the last line of `stderr`.
fn resumable(stderr: &str) -> String {
    let last = stderr.lines().last().expect("a last line");
    last.strip_prefix("miso --resume ")
        .unwrap_or_else(|| panic!("no resume command: {stderr}"))
        .to_owned()
}

#[test]
fn piped_text_without_a_prompt_is_an_error() {
    let home = Home::new();
    let untouched = Untouched::new(&home);

    let output = run_piped(&home, &["-p"], b"a diff");

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert!(output.stderr.contains("--print"), "{}", output.stderr);
    untouched.assert(&home);
}

#[test]
fn piped_input_that_cannot_be_sent_exits_1_and_submits_nothing() {
    let home = Home::new();
    let untouched = Untouched::new(&home);
    let too_large = vec![b'a'; 256 * 1024 + 1];

    for (input, reason) in [(&too_large[..], "256 KiB"), (b"ab\xff", "UTF-8")] {
        let output = run_piped(&home, &["-p", "review this"], input);

        assert_eq!(output.code, Some(1), "{}", output.stderr);
        assert_eq!(output.stdout, "");
        assert!(output.stderr.starts_with("Error: "), "{}", output.stderr);
        assert!(output.stderr.contains(reason), "{}", output.stderr);
    }
    untouched.assert(&home);
}

#[test]
fn an_endless_pipe_is_refused_once_it_is_over_the_limit() {
    let home = Home::new();
    let zeros = std::fs::File::open("/dev/zero").expect("open /dev/zero");

    let output = Print::spawn(&home, miso(&home, &["-p", "hi"]).stdin(zeros)).output();

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(output.stderr.contains("256 KiB"), "{}", output.stderr);
}

#[test]
fn prompts_that_cannot_be_sent_exit_1_before_connecting() {
    let home = Home::new();
    let untouched = Untouched::new(&home);
    let oversized = "a".repeat(32_001);

    for (prompt, reason) in [
        ("", "empty"),
        (" \n", "empty"),
        (&oversized, "32,000"),
        ("/", "/"),
        ("/help", "/help"),
        ("/clear now", "/clear"),
    ] {
        let output = run(&home, &["--continue", "-p", prompt]);

        assert_eq!(output.code, Some(1), "{reason}: {}", output.stderr);
        assert_eq!(output.stdout, "");
        assert!(output.stderr.starts_with("Error: "), "{}", output.stderr);
        assert!(output.stderr.contains(reason), "{}", output.stderr);
    }
    untouched.assert(&home);
}

#[test]
fn a_missing_login_exits_1_with_the_reason_on_stderr_only() {
    let home = Home::new();

    let output = Print::spawn(
        &home,
        miso(&home, &["-p", "hi"]).env_remove("OPENAI_API_KEY"),
    )
    .output();

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert!(output.stderr.contains("miso auth"), "{}", output.stderr);
    assert_eq!(
        output.stderr.matches("Error: ").count(),
        1,
        "{}",
        output.stderr
    );
    assert_no_lock_or_socket(&home);
}

#[test]
fn an_answer_is_printed_and_nothing_is_left_behind() {
    let home = Home::new();
    claude_says(&home, 1, "forty-two");
    // Nobody answers for this server, so it must not start.
    let marker = home.scratch().join("server-started");
    let servers = json!({ "mcpServers": { "repo": {
        "command": "/usr/bin/touch", "args": [marker] } } });
    std::fs::write(home.workspace.join(".mcp.json"), servers.to_string()).expect("write .mcp.json");
    let config = home.scratch().with_file_name("config").join("miso");
    let settings = std::fs::read_to_string(config.join("miso.toml")).expect("read miso.toml");
    let diff = home.scratch().join("diff");
    std::fs::write(&diff, "@@ -1 +1 @@\n/clear\n").expect("write the diff");

    let output = Print::spawn(
        &home,
        on_claude(&home, &["-p", "review this"])
            .stdin(std::fs::File::open(diff).expect("open the diff")),
    )
    .output();

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(output.stdout, "forty-two");
    resumable(&output.stderr);
    let given = claude_was_given(&home);
    assert!(given.contains("review this"), "{given}");
    assert!(given.contains(r"@@ -1 +1 @@\n/clear\n"), "{given}");
    assert_claude_is_gone(&home);
    assert_no_lock_or_socket(&home);
    assert!(!marker.exists(), "an unapproved server started");
    assert_eq!(
        std::fs::read_to_string(config.join("miso.toml")).expect("read miso.toml"),
        settings,
        "an answer was saved"
    );
    let log = home.diagnostics().tail();
    assert!(log.contains("role=print"), "{log}");
}

#[test]
fn a_run_is_followed_up_and_yolo_is_saved_with_the_session() {
    let home = Home::new();
    for turn in 1..=3 {
        claude_says(&home, turn, &format!("answer {turn}"));
    }

    let first = Print::spawn(&home, &mut on_claude(&home, &["--yolo", "-p", "one"])).output();
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let id = resumable(&first.stderr);
    let resumed = ["--resume", &id, "-p", "two"];
    let second = Print::spawn(&home, &mut on_claude(&home, &resumed)).output();
    let third = Print::spawn(&home, &mut on_claude(&home, &["-c", "-p", "three"])).output();

    assert_eq!(second.stdout, "answer 2", "{}", second.stderr);
    assert_eq!(third.stdout, "answer 3", "{}", third.stderr);
    assert_eq!(resumable(&second.stderr), id);
    assert_eq!(resumable(&third.stderr), id);
    let _daemon = home.spawn_daemon();
    let mut client = home.client();
    let id = id.parse().expect("a Session id");
    client.open_resume(&home, id).expect("resume");
    assert!(has_yolo(&client.attach(id)));
}

fn has_yolo(snapshot: &Value) -> bool {
    snapshot["session"]["kind"]["Root"]["yolo"] == json!(true)
}

#[test]
fn a_busy_session_is_refused_and_yolo_is_not_turned_on_for_its_work() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    let mut client = home.client();
    let id = client.open_new(&home);
    client.attach(id);
    client.submit(id, "busy marker");
    home.proxy.wait_for_connections(1);

    let output = run(
        &home,
        &["--yolo", "--resume", &id.to_string(), "-p", "second"],
    );

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert_eq!(resumable(&output.stderr), id.to_string());
    let snapshot = client.attach(id);
    assert!(!has_yolo(&snapshot), "{snapshot}");
    assert!(!snapshot.to_string().contains("second"), "{snapshot}");
}

#[test]
fn a_cut_off_session_is_refused_with_no_daemon() {
    let home = Home::new();
    let daemon = home.spawn_daemon();
    let mut client = home.client();
    let id = client.open_new(&home);
    client.attach(id);
    client.submit(id, "cut off marker");
    home.proxy.wait_for_connections(1);
    client.wait_until_stored(id);
    drop(daemon);
    let log = session_log(&home.config_dir(), &id.to_string()).expect("the Session Log");
    let left = std::fs::read(&log).expect("read the log");

    let output = run(&home, &["--resume", &id.to_string(), "-p", "second"]);

    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert_eq!(resumable(&output.stderr), id.to_string());
    assert_eq!(std::fs::read(&log).expect("read the log"), left);
    assert_eq!(home.proxy.connections(), 1);
}

fn session_log(dir: &std::path::Path, id: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.find_map(|entry| {
        let path = entry.ok()?.path();
        if path.is_dir() {
            session_log(&path, id)
        } else {
            path.file_name()?.to_str()?.contains(id).then_some(path)
        }
    })
}

#[test]
fn ctrl_c_exits_130_and_leaves_nothing_behind() {
    let home = Home::new();
    let print = Print::spawn(&home, &mut miso(&home, &["-p", "hi"]));
    home.proxy.wait_for_connections(1);

    print.signal(libc::SIGINT);
    let output = print.output();

    assert_eq!(output.code, Some(130), "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert!(output.stderr.contains("interrupted"), "{}", output.stderr);
    assert_no_lock_or_socket(&home);
}

/// The run cannot return: it is writing an answer larger than the pipe, which nobody reads.
#[test]
fn a_fast_exit_ends_a_run_that_is_stuck_writing_its_answer() {
    for (signals, code) in [
        (&[libc::SIGINT, libc::SIGINT][..], 130),
        (&[libc::SIGTERM], 128 + libc::SIGTERM),
        (&[libc::SIGHUP], 128 + libc::SIGHUP),
    ] {
        let home = Home::new();
        claude_says(&home, 1, &"a".repeat(1024 * 1024));
        let mut print = Print::spawn(&home, &mut on_claude(&home, &["-p", "hi"]));
        let mut stdout = print.child.stdout.take().expect("stdout");
        // The first byte shows that the run has started writing.
        stdout.read_exact(&mut [0]).expect("the answer begins");

        for (sent, signal) in signals.iter().enumerate() {
            if sent > 0 {
                std::thread::sleep(Duration::from_millis(300));
                assert!(print.exited().is_none(), "one Ctrl-C waits for the run");
            }
            print.signal(*signal);
        }
        let output = print.output();

        assert_eq!(output.code, Some(code), "{}", output.stderr);
        assert_claude_is_gone(&home);
        assert_no_lock_or_socket(&home);
    }
}

#[test]
fn a_running_daemon_is_used_and_left_running() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut client = home.client();
    let print = Print::spawn(&home, &mut miso(&home, &["-p", "daemon marker"]));
    home.proxy.wait_for_connections(1);

    // The Daemon holds the run's Session: were it hosted elsewhere, its log would be locked.
    // The provider can start before the Session log reaches disk, where Continue looks for it.
    let opened = eventually("join the run", || {
        match client.open(&home, json!("Continue")) {
            Err(error) if error["data"].get("NotFound").is_some() => None,
            result => Some(result.expect("join the run")),
        }
    });
    let id = harness::session_id(&opened["Opened"]["session_id"]);
    let snapshot = client.attach(id).to_string();
    assert!(snapshot.contains("daemon marker"), "{snapshot}");
    assert_eq!(home.proxy.connections(), 1);

    print.signal(libc::SIGINT);
    let output = print.output();

    assert_eq!(output.code, Some(130), "{}", output.stderr);
    assert!(daemon.exited().is_none(), "the daemon is still up");
    home.client();
}

#[test]
fn a_reader_that_left_ends_the_run_quietly() {
    let home = Home::new();
    claude_says(&home, 1, "forty-two");
    let mut print = Print::spawn(&home, &mut on_claude(&home, &["-p", "hi"]));

    drop(print.child.stdout.take());
    let output = print.output();

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert!(!output.stderr.contains("panicked"), "{}", output.stderr);
    resumable(&output.stderr);
}

#[test]
fn a_closed_stderr_changes_neither_the_answer_nor_the_exit_code() {
    let home = Home::new();
    claude_says(&home, 1, "forty-two");
    for (prompt, code, answer) in [("hi", 0, "forty-two"), ("/help", 1, "")] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);
        let child = on_claude(&home, &["-p", prompt])
            .stdout(Stdio::piped())
            .stderr(writer)
            .spawn()
            .expect("spawn miso -p");
        let stderr = home.scratch().join("unused");
        std::fs::write(&stderr, "").expect("create the stderr file");

        let output = Print { child, stderr }.output();

        assert_eq!(output.code, Some(code));
        assert_eq!(output.stdout, answer);
    }
}

/// Queues the start of an answer that the scripted `claude` never finishes.
fn claude_starts(home: &Home, turn: usize, text: &str) {
    claude_says(home, turn, text);
    let reply = home.scratch().join(format!("reply-{turn}"));
    let whole = std::fs::read_to_string(&reply).expect("the reply");
    let started: String = whole
        .lines()
        .take(3)
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(reply, started).expect("queue a part");
}

/// The output of a `miso -p` started in `cwd` whose Daemon is killed mid-answer, and the Session's
/// id. `before` runs just before the Daemon is.
fn killed_mid_answer(home: &Home, cwd: &Path, before: impl FnOnce()) -> (Output, String) {
    claude_starts(home, 1, "cut off");
    claude_says(home, 2, "forty-two");
    // The login shell of a restarted Daemon must not find a real `claude`: failing, it leaves the
    // work until the Session is opened, with the run's own environment.
    let with_fake = |args: &[&str]| {
        let mut command = on_claude(home, args);
        command.env("SHELL", "/usr/bin/false").current_dir(cwd);
        command
    };
    let daemon = home.spawn(with_fake(&[]));
    let mut client = home.client();
    let _launched = StopDaemon(home);
    let print = Print::spawn(home, &mut with_fake(&["-p", "hi"]));
    let opened = eventually("join the run", || {
        match client.open(home, json!("Continue")) {
            Err(error) if error["data"].get("NotFound").is_some() => None,
            result => Some(result.expect("join the run")),
        }
    });
    let id = harness::session_id(&opened["Opened"]["session_id"]);
    eventually("the answer has begun", || {
        client
            .attach(id)
            .to_string()
            .contains("cut off")
            .then_some(())
    });
    client.wait_until_stored(id);

    before();
    drop(daemon);
    (print.output(), id.to_string())
}

#[test]
fn a_run_whose_daemon_is_killed_mid_answer_finishes_with_the_answer() {
    let home = Home::new();

    let (output, id) = killed_mid_answer(&home, &home.workspace, || {});

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(output.stdout, "forty-two");
    assert_eq!(resumable(&output.stderr), id);
}

/// The folder the run started in can become a repository of its own while it runs, such as after
/// the model runs `git init` there. The Session is still resumed from its Workspace Root.
#[test]
fn a_run_whose_folder_became_a_repository_still_reopens_its_session() {
    let home = Home::new();
    let git_init = |dir: &Path| {
        let mut git = Command::new("git");
        let made = git.args(["init", "-q"]).current_dir(dir).status();
        assert!(made.expect("run git").success(), "git init");
    };
    git_init(&home.workspace);
    let nested = home.workspace.join("nested");
    std::fs::create_dir(&nested).expect("create the folder");

    let (output, _) = killed_mid_answer(&home, &nested, || git_init(&nested));

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(output.stdout, "forty-two");
}

/// Connecting again would start the Daemon, and the work, that the user stopped.
#[test]
fn miso_stop_ends_a_run_and_the_daemon_stays_stopped() {
    let home = Home::new();
    let _daemon = home.spawn_daemon();
    drop(home.client());
    let print = Print::spawn(&home, &mut miso(&home, &["-p", "hi"]));
    home.proxy.wait_for_connections(1);

    let stopped = run(&home, &["stop"]);
    let output = print.output();

    assert_eq!(stopped.code, Some(0), "{}", stopped.stderr);
    assert_eq!(output.code, Some(1), "{}", output.stderr);
    assert!(
        output.stderr.contains("the daemon was stopped"),
        "{}",
        output.stderr
    );
    resumable(&output.stderr);
    let status = run(&home, &["status"]);
    assert!(status.stdout.contains("stopped"), "{}", status.stdout);
}
