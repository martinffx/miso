//! The scripted `claude` in `bin/`: what it will reply, and what each start of it was given.

use crate::project::ClientEnv;
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::{Path, PathBuf};

pub(crate) struct FakeClaude {
    dir: tempfile::TempDir,
    replies: Cell<usize>,
}

/// One line the process was given after the handshake.
#[derive(Debug, PartialEq)]
pub(crate) enum Given {
    Text(String),
    Answer { call: String, output: String },
}

pub(crate) struct Start {
    pub(crate) argv: Vec<String>,
    pub(crate) directory: PathBuf,
    pid: String,
    /// The `initialize` request.
    pub(crate) handshake: Value,
    /// As listed to Claude Code.
    pub(crate) tools: Value,
    pub(crate) given: Vec<Given>,
}

impl FakeClaude {
    pub(crate) fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            replies: Cell::new(0),
        }
    }

    /// An environment whose PATH finds the fake, with `more` added.
    pub(crate) fn env(&self, more: &[(&str, &str)]) -> ClientEnv {
        let bin = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/provider/claude_agent/tests/bin"
        );
        let path = format!("{bin}:/usr/bin:/bin");
        let dir = self.dir.path().to_str().unwrap();
        let vars = [("PATH", path.as_str()), ("FAKE_DIR", dir)];
        ClientEnv::from_vars(vars.iter().chain(more).copied())
    }

    /// Queues the reply to the next turn.
    pub(crate) fn reply(&self, lines: Vec<Value>) {
        self.replies.set(self.replies.get() + 1);
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let name = format!("reply-{}", self.replies.get());
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    pub(crate) fn starts(&self) -> Vec<Start> {
        (1..)
            .map(|n| self.dir.path().join(format!("start-{n}")))
            .take_while(|dir| dir.exists())
            .map(|dir| Start::read(&dir))
            .collect()
    }
}

impl Start {
    fn read(dir: &Path) -> Self {
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
        let mut tools = Value::Null;
        let mut given = Vec::new();
        for line in text("stdin").lines() {
            let mut line: Value = serde_json::from_str(line).unwrap();
            if line["type"] == "user" {
                given.push(Given::Text(string(&line["message"]["content"][0]["text"])));
                continue;
            }
            let mut result = line["response"]["response"]["mcp_response"]["result"].take();
            match string(&line["response"]["request_id"]).strip_prefix("call-") {
                Some(call) => given.push(Given::Answer {
                    call: call.into(),
                    output: string(&result["content"][0]["text"]),
                }),
                None => tools = result["tools"].take(),
            }
        }
        Self {
            argv: text("argv").lines().map(str::to_owned).collect(),
            directory: text("cwd").trim().into(),
            pid: text("pid").trim().into(),
            handshake: serde_json::from_str(&text("first")).unwrap_or_default(),
            tools,
            given,
        }
    }

    /// Waits until the process is gone. A kill gives no event to wait on, so this looks for it on a
    /// short real-time interval.
    pub(crate) async fn gone(&self) {
        for _ in 0..500 {
            let ps = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &self.pid])
                .output()
                .unwrap();
            let stat = String::from_utf8(ps.stdout).unwrap();
            if stat.trim().is_empty() || stat.trim().starts_with('Z') {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("claude {} is still running", self.pid);
    }

    /// The only text the process was given.
    pub(crate) fn only_text(&self) -> &str {
        match &self.given[..] {
            [Given::Text(text)] => text,
            other => panic!("not one text: {other:?}"),
        }
    }
}

fn string(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn event(event: Value) -> Value {
    json!({"type": "stream_event", "event": event})
}

/// Says `text` and ends the turn.
pub(crate) fn says(text: &str) -> Vec<Value> {
    says_to(text, &[])
}

/// As `says`, the `result` naming the user messages it answers, as `@U<n>` stands for them: the
/// n-th this start was given. Names none when `answered` is empty, as an older `claude` did.
pub(crate) fn says_to(text: &str, answered: &[usize]) -> Vec<Value> {
    let mut result = json!({"type": "result", "is_error": false});
    if !answered.is_empty() {
        result["user_message_uuids"] = answered.iter().map(|n| format!("@U{n}")).collect();
    }
    vec![
        event(json!({"type": "message_start", "message": {"usage": {}}})),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text"}}),
        ),
        event(json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": text}})),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "message_stop"})),
        result,
    ]
}

/// Calls tools, each `(id, name, arguments)`, and waits for their results. Claude Code repeats
/// the message and sends heartbeats while it waits.
pub(crate) fn calls(tools: &[(&str, &str, Value)]) -> Vec<Value> {
    let mut lines = vec![event(
        json!({"type": "message_start", "message": {"usage": {}}}),
    )];
    for (index, (id, name, arguments)) in tools.iter().enumerate() {
        lines.extend([
            event(
                json!({"type": "content_block_start", "index": index, "content_block":
                {"type": "tool_use", "id": id, "name": format!("mcp__miso__{name}")}}),
            ),
            event(json!({"type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": arguments.to_string()}})),
            event(json!({"type": "content_block_stop", "index": index})),
            json!({"type": "control_request", "request_id": format!("call-{id}"), "request": {
                "subtype": "mcp_message", "server_name": "miso", "message": {
                    "jsonrpc": "2.0", "id": index + 2, "method": "tools/call", "params": {
                        "name": name, "arguments": arguments,
                        "_meta": {"claudecode/toolUseId": id}}}}}),
        ]);
    }
    lines.extend([
        event(json!({"type": "message_stop"})),
        json!({"type": "assistant", "message": {"role": "assistant", "content": []}}),
        json!({"type": "tool_progress"}),
    ]);
    lines
}

/// A message that calls the tool `id` by its bare `name`. Claude Code refuses it itself: no
/// `tools/call` is made, and the reply carries on with a corrected call.
pub(crate) fn refused(id: &str, name: &str, arguments: Value) -> Vec<Value> {
    vec![
        event(json!({"type": "message_start", "message": {"usage": {}}})),
        event(
            json!({"type": "content_block_start", "index": 0, "content_block":
            {"type": "tool_use", "id": id, "name": name}}),
        ),
        event(json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": arguments.to_string()}})),
        event(json!({"type": "content_block_stop", "index": 0})),
        event(json!({"type": "message_stop"})),
    ]
}

/// `lines`, after which the process exits.
pub(crate) fn then_dies(mut lines: Vec<Value>) -> Vec<Value> {
    lines.push(json!({"type": "die"}));
    lines
}

/// As `calls`, but Claude Code has given up on the call `id` by the time the reply ends.
pub(crate) fn calls_and_gives_up(id: &str, name: &str, arguments: Value) -> Vec<Value> {
    let mut lines = calls(&[(id, name, arguments)]);
    let cancel = json!({"type": "control_cancel_request", "request_id": format!("call-{id}")});
    lines.insert(lines.len() - 3, cancel);
    lines
}

/// A message that calls the tool `id` and ends, but Claude Code does not run the tool (it cut the
/// stream inside the call and went on, or the reply was refused): no `tools/call` is made. The turn
/// carries on by itself with `text`, and its `result` names only the first user message.
pub(crate) fn calls_and_carries_on(
    id: &str,
    name: &str,
    arguments: Value,
    text: &str,
) -> Vec<Value> {
    let mut lines = refused(id, &format!("mcp__miso__{name}"), arguments);
    lines.extend(says_to(text, &[1]));
    lines
}
