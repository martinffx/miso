//! `miso acp` as the real binary, driven over its stdin and stdout like an editor would.

use super::harness::{Home, WAIT, eventually};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// A running `miso acp`, killed when it drops. Every read has a timeout.
struct Acp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<String>,
    stderr: Receiver<String>,
}

fn lines_of(source: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(source).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

impl Acp {
    fn spawn(mut command: std::process::Command) -> Self {
        let mut child = command
            .arg("acp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn miso acp");
        Self {
            stdin: child.stdin.take(),
            stdout: lines_of(child.stdout.take().expect("stdout")),
            stderr: lines_of(child.stderr.take().expect("stderr")),
            child,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{message}").expect("write to miso acp");
    }

    /// The next stdout line, parsed; `None` once stdout closes.
    fn next_line(&mut self) -> Option<Value> {
        match self.stdout.recv_timeout(WAIT) {
            Ok(line) => {
                Some(serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout {line:?}: {e}")))
            }
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("timed out reading miso acp's stdout"),
        }
    }

    /// Closes stdin and waits for the process to exit.
    fn close_stdin_and_wait(&mut self) -> ExitStatus {
        self.stdin = None;
        let started = std::time::Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(started.elapsed() < WAIT, "miso acp exits when stdin closes");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Reads until the answer to request `id`: the notifications that came before it, and it.
    fn until_answer(&mut self, id: u64) -> (Vec<Value>, Value) {
        let mut before = Vec::new();
        loop {
            let line = self.next_line().expect("stdout stays open");
            if line["id"] == json!(id) {
                return (before, line);
            }
            before.push(line);
        }
    }

    /// Sends a request and reads until its answer.
    fn ask(&mut self, id: u64, method: &str, params: Value) -> (Vec<Value>, Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.until_answer(id)
    }

    /// Sends `initialize` and reads its answer.
    fn start(&mut self) {
        self.send(initialize(1));
        self.until_answer(1);
    }

    fn stderr_text(&self) -> String {
        // The channel ends when stderr closes (a launched Daemon gets a null stderr), so this
        // reads to the end.
        self.stderr.iter().collect::<Vec<_>>().join("\n")
    }
}

impl Drop for Acp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn initialize(version: u64) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": version, "clientCapabilities": {} } })
}

#[test]
fn initialize_answers_v1_with_the_advertised_capabilities() {
    let home = Home::new();
    let mut acp = Acp::spawn(home.miso_command());

    acp.send(initialize(1));
    let reply = acp.next_line().expect("a reply");

    assert_eq!(reply["id"], json!(1), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["protocolVersion"], json!(1), "{reply}");
    let capabilities = &result["agentCapabilities"];
    assert_eq!(capabilities["loadSession"], json!(true), "{reply}");
    let sessions = &capabilities["sessionCapabilities"];
    assert!(sessions["list"].is_object(), "{reply}");
    assert!(sessions["resume"].is_object(), "{reply}");
    assert!(sessions["close"].is_null(), "{reply}");
    for unsupported in [
        &capabilities["promptCapabilities"]["image"],
        &capabilities["promptCapabilities"]["audio"],
        &capabilities["promptCapabilities"]["embeddedContext"],
        &capabilities["mcpCapabilities"]["http"],
        &capabilities["mcpCapabilities"]["sse"],
    ] {
        assert!(!unsupported.as_bool().unwrap_or(false), "{reply}");
    }
    assert!(
        result["authMethods"]
            .as_array()
            .is_none_or(|methods| methods.is_empty()),
        "{reply}"
    );
    assert_eq!(result["agentInfo"]["name"], json!("miso"), "{reply}");
    assert_eq!(
        result["agentInfo"]["version"],
        json!(env!("CARGO_PKG_VERSION")),
        "{reply}"
    );
    // Initialize starts no Daemon.
    assert!(!home.socket().exists());
}

#[test]
fn a_client_asking_for_a_newer_version_gets_v1() {
    let home = Home::new();
    let mut acp = Acp::spawn(home.miso_command());

    acp.send(initialize(99));

    assert_eq!(
        acp.next_line().expect("a reply")["result"]["protocolVersion"],
        json!(1)
    );
}

#[test]
fn stdout_holds_only_json_rpc_and_unknown_methods_are_refused() {
    let home = Home::new();
    let mut acp = Acp::spawn(home.miso_command());
    acp.send(initialize(1));
    // The SDK refuses anything sent before the initialize reply, so wait for it.
    let first = acp.next_line().expect("initialize reply");
    acp.send(
        json!({ "jsonrpc": "2.0", "id": 2, "method": "session/close",
        "params": { "sessionId": "00000000-0000-0000-0000-000000000000" } }),
    );
    acp.send(json!({ "jsonrpc": "2.0", "id": 3, "method": "no/such/method", "params": {} }));
    // Not JSON-RPC at all: the answer, if any, must still be JSON-RPC.
    writeln!(acp.stdin.as_mut().expect("stdin"), "not json").expect("write");

    acp.close_stdin_and_wait();
    let mut replies = vec![first];
    while let Some(line) = acp.next_line() {
        assert_eq!(line["jsonrpc"], json!("2.0"), "{line}");
        replies.push(line);
    }

    let by_id = |id: u64| replies.iter().find(|r| r["id"] == json!(id));
    assert!(by_id(1).expect("initialize")["result"].is_object());
    // `session/close` is never served: it would have to cancel work a TUI may have started.
    for id in [2, 3] {
        assert_eq!(
            by_id(id).expect("an answer")["error"]["code"],
            json!(-32601)
        );
    }
}

#[test]
fn the_process_exits_when_stdin_closes() {
    let home = Home::new();
    let mut acp = Acp::spawn(home.miso_command());
    acp.send(initialize(1));
    acp.next_line().expect("a reply");

    let status = acp.close_stdin_and_wait();

    assert!(status.success(), "{status:?} {}", acp.stderr_text());
}

#[test]
fn a_bad_config_fails_on_stderr_with_nothing_on_stdout() {
    let home = Home::new();
    let config = tempfile::tempdir().expect("config dir");
    std::fs::create_dir(config.path().join("miso")).expect("create dir");
    std::fs::write(config.path().join("miso").join("miso.toml"), "theme = [").expect("write");
    let mut command = home.miso_command();
    command.env("XDG_CONFIG_HOME", config.path());
    let mut acp = Acp::spawn(command);

    let status = acp.close_stdin_and_wait();

    assert!(!status.success());
    assert_eq!(acp.next_line(), None, "stdout stays empty");
    assert!(acp.stderr_text().contains("Error:"));
}

/// The ids of the Sessions `session/list` shows, for `params`.
fn listed(acp: &mut Acp, id: u64, params: Value) -> Vec<Value> {
    let (_, answer) = acp.ask(id, "session/list", params);
    answer["result"]["sessions"]
        .as_array()
        .unwrap_or_else(|| panic!("a list: {answer}"))
        .clone()
}

#[test]
fn a_session_created_over_acp_is_listed_and_loaded_by_another_editor() {
    let home = Home::new();
    // The Daemon is the harness's, so it is stopped with it. Wait until it listens, so that no
    // `miso acp` starts one of its own.
    let _daemon = home.spawn_daemon();
    drop(home.client());
    let workspace = json!(home.workspace);

    let mut editor = Acp::spawn(home.miso_command());
    editor.start();
    let (_, created) = editor.ask(
        2,
        "session/new",
        json!({ "cwd": workspace, "mcpServers": [] }),
    );
    let session = created["result"]["sessionId"].clone();
    assert!(session.is_string(), "{created}");
    // The model never answers, so the prompt stays open; its message is what the Session holds.
    editor.send(
        json!({ "jsonrpc": "2.0", "id": 3, "method": "session/prompt",
        "params": { "sessionId": session, "prompt": [{ "type": "text", "text": "hello" }] } }),
    );
    home.proxy.wait_for_connections(1);

    // A Session with no turn is not listed, so the prompt has to have reached the Daemon.
    let mut next_id = 10;
    let mut find = |acp: &mut Acp, params: Value| {
        eventually("the Session is listed", || {
            next_id += 1;
            listed(acp, next_id, params.clone())
                .into_iter()
                .find(|info| info["sessionId"] == session)
        })
    };
    let everywhere = find(&mut editor, json!({}));
    let here = find(&mut editor, json!({ "cwd": workspace }));
    for info in [&everywhere, &here] {
        assert_eq!(info["cwd"], workspace, "{info}");
        assert_eq!(info["title"], json!("hello"), "{info}");
        assert!(info["updatedAt"].is_string(), "{info}");
    }

    // Another editor, another `miso acp`, opens it from the list.
    let mut other = Acp::spawn(home.miso_command());
    other.start();
    let (replay, loaded) = other.ask(
        2,
        "session/load",
        json!({ "sessionId": session, "cwd": workspace, "mcpServers": [] }),
    );
    assert!(loaded["error"].is_null(), "{loaded}");
    let said: Vec<_> = replay
        .iter()
        .filter(|message| {
            message["params"]["update"]["sessionUpdate"] == json!("user_message_chunk")
        })
        .map(|message| message["params"]["update"]["content"]["text"].clone())
        .collect();
    assert_eq!(
        said,
        [json!("hello")],
        "the replay comes before the answer: {replay:?}"
    );
    assert!(
        replay
            .iter()
            .all(|message| message["params"]["sessionId"] == session),
        "{replay:?}"
    );
}

const FAKE_CLAUDE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/crates/provider/claude/src/claude_agent/fake_claude/bin"
);

/// `miso` on the scripted `claude`, which gives `answer` to its first turn.
fn on_claude(home: &Home, answer: &str) -> std::process::Command {
    let event = |event: Value| json!({ "type": "stream_event", "event": event });
    let lines = [
        event(json!({ "type": "message_start", "message": { "usage": {} } })),
        event(json!({ "type": "content_block_start", "index": 0,
            "content_block": { "type": "text" } })),
        event(json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": answer } })),
        event(json!({ "type": "content_block_stop", "index": 0 })),
        event(json!({ "type": "message_stop" })),
        json!({ "type": "result", "is_error": false }),
    ];
    let lines: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(home.scratch().join("reply-1"), lines).expect("queue a reply");
    let mut command = home.miso_command();
    command
        .env("MISO_MODEL", "claude-agent/haiku")
        .env("PATH", format!("{FAKE_CLAUDE}:/usr/bin:/bin"))
        .env("FAKE_DIR", home.scratch());
    command
}

/// Stops a Daemon that `miso acp` started while the harness's was gone, which no guard holds.
/// It must drop after the `miso acp`, which would else start another.
struct Launched<'a>(&'a Home);

impl Drop for Launched<'_> {
    fn drop(&mut self) {
        if std::os::unix::net::UnixStream::connect(self.0.socket()).is_ok() {
            // Caught: this may run while a failed test unwinds.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.0.client().call("shutdown", json!({}))
            }));
        }
    }
}

#[test]
fn a_thread_with_no_turns_survives_a_daemon_restart_under_its_id() {
    let home = Home::new();
    let command = on_claude(&home, "forty-two");
    let daemon = home.spawn(on_claude(&home, "forty-two"));
    drop(home.client());
    let _launched = Launched(&home);
    let mut editor = Acp::spawn(command);
    editor.start();
    let (_, created) = editor.ask(
        2,
        "session/new",
        json!({ "cwd": home.workspace, "mcpServers": [] }),
    );
    let session = created["result"]["sessionId"].clone();
    assert!(session.is_string(), "{created}");
    // Another model of the provider the Session is on, so that the scripted `claude` answers.
    let mut seen = Vec::new();
    for (id, option, value) in [(3, "mode", "plan"), (4, "model", "claude-agent/sonnet")] {
        let (before, answer) = editor.ask(
            id,
            "session/set_config_option",
            json!({ "sessionId": session, "configId": option, "value": value }),
        );
        assert!(answer["error"].is_null(), "{answer}");
        seen.extend(before);
    }
    // A Model picked before the first turn reaches the thread after the reply, and the Daemon
    // must not go before the thread has it.
    let sonnet = |message: &Value| {
        message["params"]["update"]["sessionUpdate"] == json!("config_option_update")
            && message
                .to_string()
                .contains(r#""currentValue":"claude-agent/sonnet""#)
    };
    while !seen.iter().any(sonnet) {
        seen.push(editor.next_line().expect("stdout stays open"));
    }

    drop(daemon);
    let _restarted = home.spawn(on_claude(&home, "forty-two"));
    let mut client = home.client();
    // It has no log, so only the thread can have brought it back.
    eventually("the thread reopens its Session", || {
        client
            .open(&home, json!({ "Resume": { "id": session } }))
            .ok()
    });
    // The thread restores after it attaches, so the Daemon shows them a moment later.
    let id = super::harness::session_id(&session);
    eventually("the Mode and the Model are restored", || {
        let snapshot = client.attach(id);
        let mode = snapshot["live"]
            .as_array()
            .is_some_and(|live| live.contains(&json!({ "Mode": "plan" })));
        let model = snapshot["session"]["kind"]["Root"]["model"] == json!("claude-agent/sonnet");
        (mode && model).then_some(())
    });
    let (updates, answer) = editor.ask(
        5,
        "session/prompt",
        json!({ "sessionId": session, "prompt": [{ "type": "text", "text": "hello" }] }),
    );

    assert_eq!(
        answer["result"]["stopReason"],
        json!("end_turn"),
        "{answer}"
    );
    let said: String = updates
        .iter()
        .filter(|message| {
            message["params"]["update"]["sessionUpdate"] == json!("agent_message_chunk")
        })
        .filter_map(|message| message["params"]["update"]["content"]["text"].as_str())
        .collect();
    assert_eq!(said, "forty-two", "{updates:?}");
}

#[test]
fn an_idle_thread_with_turns_is_back_in_plan_mode_after_a_daemon_restart() {
    let home = Home::new();
    let command = on_claude(&home, "forty-two");
    let daemon = home.spawn(on_claude(&home, "forty-two"));
    drop(home.client());
    let _launched = Launched(&home);
    let mut editor = Acp::spawn(command);
    editor.start();
    let (_, created) = editor.ask(
        2,
        "session/new",
        json!({ "cwd": home.workspace, "mcpServers": [] }),
    );
    let session = created["result"]["sessionId"].clone();
    assert!(session.is_string(), "{created}");
    let (_, answer) = editor.ask(
        3,
        "session/set_config_option",
        json!({ "sessionId": session, "configId": "mode", "value": "plan" }),
    );
    assert!(answer["error"].is_null(), "{answer}");
    let (_, answer) = editor.ask(
        4,
        "session/prompt",
        json!({ "sessionId": session, "prompt": [{ "type": "text", "text": "hello" }] }),
    );
    assert_eq!(
        answer["result"]["stopReason"],
        json!("end_turn"),
        "{answer}"
    );

    drop(daemon);
    let _restarted = home.spawn(on_claude(&home, "forty-two"));
    let mut client = home.client();
    let id = super::harness::session_id(&session);
    eventually("the thread reopens its Session", || {
        client
            .open(&home, json!({ "Resume": { "id": session } }))
            .ok()
    });
    // A reloaded idle root opens in the configured Mode, so only the thread can have set it.
    eventually("the Mode is restored", || {
        client.attach(id)["live"]
            .as_array()
            .is_some_and(|live| live.contains(&json!({ "Mode": "plan" })))
            .then_some(())
    });
}
