//! `miso acp` as the real binary, driven over its stdin and stdout like an editor would.

use super::harness::{Home, WAIT};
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

    fn stderr_text(&self) -> String {
        self.stderr.try_iter().collect::<Vec<_>>().join("\n")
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
