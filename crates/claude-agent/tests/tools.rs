//! Tool hand-off through `ClaudeProcess`, against a fake `claude` that plays Claude Code's side.

#[path = "support/fake_claude.rs"]
mod fake_claude;

use claude_agent::{ClaudeProcess, Error, Message, ToolDef};
use fake_claude::Fake;
use serde_json::{Value, json};

fn call(request_id: &str, rpc_id: u64, name: &str, tool_use_id: &str) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {
        "subtype": "mcp_message", "server_name": "tools",
        "message": {"jsonrpc": "2.0", "id": rpc_id, "method": "tools/call", "params": {
            "name": name, "arguments": {}, "_meta": {"claudecode/toolUseId": tool_use_id}}}}})
}

fn mcp(request_id: &str, message: Value) -> Value {
    json!({"type": "control_request", "request_id": request_id, "request": {
        "subtype": "mcp_message", "server_name": "tools", "message": message}})
}

fn fake() -> Fake {
    let mut fake = Fake::new("mcp");
    fake.options.tools = vec![ToolDef {
        name: "lookup".into(),
        description: "Looks a key up".into(),
        input_schema: json!({"type": "object"}),
    }];
    fake
}

/// Makes the fake print `lines` (then a `note`, which the reader passes on only after it has
/// served every line before it) when it gets the user text `emit <name>`.
fn script(fake: &Fake, name: &str, lines: &[Value]) {
    let mut text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    text.push_str("{\"type\":\"note\"}\n");
    std::fs::write(fake.records.path().join(name), text).expect("script");
}

async fn emit(process: &mut ClaudeProcess, name: &str) {
    process.send_user(&format!("emit {name}")).expect("send");
    wait_for(process, "note").await;
}

async fn wait_for(process: &mut ClaudeProcess, kind: &str) -> Option<String> {
    loop {
        match process.next().await.expect("message") {
            Message::Unknown(u) if u.kind == kind => return u.subtype,
            _ => {}
        }
    }
}

/// Waits until the fake has received the control response for `request_id`.
async fn replied(process: &mut ClaudeProcess, request_id: &str) {
    replied_all(process, &[request_id]).await;
}

/// Waits for all of them, in whatever order the fake saw them.
async fn replied_all(process: &mut ClaudeProcess, request_ids: &[&str]) {
    let mut left: Vec<&str> = request_ids.to_vec();
    while !left.is_empty() {
        let seen = wait_for(process, "replied").await;
        left.retain(|id| Some(*id) != seen.as_deref());
    }
}

fn stdin(fake: &Fake) -> Vec<Value> {
    let lines = fake.record("stdin");
    lines
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect()
}

/// Waits, without calling `next`, until the fake has got a control response. There is no event
/// to wait on when nobody polls, so this checks its records on a short real-time interval.
async fn served(fake: &Fake) {
    for _ in 0..500 {
        if stdin(fake).iter().any(|l| l["type"] == "control_response") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("not served");
}

fn reply<'a>(lines: &'a [Value], request_id: &str) -> &'a Value {
    lines
        .iter()
        .find(|l| l["response"]["request_id"] == request_id)
        .unwrap_or_else(|| panic!("no reply to {request_id}"))
}

fn text_of(reply: &Value) -> &str {
    reply["response"]["response"]["mcp_response"]["result"]["content"][0]["text"]
        .as_str()
        .expect("text")
}

#[tokio::test]
async fn a_result_given_before_the_call_answers_it_on_arrival() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    process.answer_tool("toolu_1", "out").expect("answer");
    script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
    emit(&mut process, "c").await;
    replied(&mut process, "R4").await;
    let lines = stdin(&fake);
    let r = reply(&lines, "R4");
    assert_eq!(r["response"]["subtype"], "success");
    assert_eq!(r["response"]["response"]["mcp_response"]["id"], 2);
    assert_eq!(text_of(r), "out");
    assert_eq!(
        r["response"]["response"]["mcp_response"]["result"]["isError"],
        false
    );
}

#[tokio::test]
async fn a_call_is_held_until_its_result_is_given() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
    emit(&mut process, "c").await;
    assert!(
        stdin(&fake).iter().all(|l| l["type"] != "control_response"),
        "answered before the result was given"
    );
    process.answer_tool("toolu_1", "late").expect("answer");
    replied(&mut process, "R4").await;
    assert_eq!(text_of(reply(&stdin(&fake), "R4")), "late");
}

#[tokio::test]
async fn two_calls_in_one_reply_each_get_their_own_result() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    script(
        &fake,
        "c",
        &[
            call("R4", 2, "lookup", "toolu_1"),
            call("R5", 3, "lookup", "toolu_2"),
        ],
    );
    emit(&mut process, "c").await;
    // The second is answered first, and a result for an unseen call stays put.
    process.answer_tool("toolu_2", "two").expect("answer");
    process.answer_tool("toolu_9", "unused").expect("answer");
    process.answer_tool("toolu_1", "one").expect("answer");
    replied_all(&mut process, &["R4", "R5"]).await;
    let lines = stdin(&fake);
    assert_eq!(text_of(reply(&lines, "R4")), "one");
    assert_eq!(
        reply(&lines, "R4")["response"]["response"]["mcp_response"]["id"],
        2
    );
    assert_eq!(text_of(reply(&lines, "R5")), "two");
    assert_eq!(
        reply(&lines, "R5")["response"]["response"]["mcp_response"]["id"],
        3
    );
}

#[tokio::test]
async fn text_queued_before_the_last_result_is_sent_first() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
    emit(&mut process, "c").await;
    process.send_user("one more thing").expect("send");
    process.answer_tool("toolu_1", "out").expect("answer");
    replied(&mut process, "R4").await;
    let kinds: Vec<String> = stdin(&fake)
        .iter()
        .map(|l| match l["type"].as_str() {
            Some("user") => l["message"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned(),
            other => other.unwrap().to_owned(),
        })
        .collect();
    assert_eq!(kinds, ["emit c", "one more thing", "control_response"]);
}

#[tokio::test]
async fn an_unknown_tool_or_a_missing_tool_use_id_is_refused_at_once() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    let mut no_id = call("R6", 4, "lookup", "x");
    no_id["request"]["message"]["params"]["_meta"] = json!({});
    script(&fake, "c", &[call("R5", 3, "nosuch", "toolu_1"), no_id]);
    emit(&mut process, "c").await;
    replied(&mut process, "R6").await;
    let lines = stdin(&fake);
    for id in ["R5", "R6"] {
        let rpc = &reply(&lines, id)["response"]["response"]["mcp_response"];
        assert_eq!(rpc["error"]["code"], -32602, "{id}");
        assert!(rpc.get("result").is_none(), "{id}");
    }
}

#[tokio::test]
async fn initialize_and_tools_list_describe_the_tools() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2099-01-01", "capabilities": {}}});
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let other = json!({"jsonrpc": "2.0", "id": 2, "method": "resources/list"});
    script(
        &fake,
        "c",
        &[
            mcp("R1", init),
            mcp("R2", list),
            mcp("R3", note),
            mcp("R4", other),
        ],
    );
    emit(&mut process, "c").await;
    replied(&mut process, "R4").await;
    let lines = stdin(&fake);
    let rpc = |id| &reply(&lines, id)["response"]["response"]["mcp_response"];
    assert_eq!(rpc("R1")["result"]["protocolVersion"], "2099-01-01");
    assert_eq!(rpc("R1")["result"]["serverInfo"]["name"], "tools");
    assert_eq!(
        rpc("R2")["result"]["tools"][0],
        json!({"name": "lookup", "description": "Looks a key up",
            "inputSchema": {"type": "object"},
            "_meta": {"anthropic/alwaysLoad": true, "anthropic/maxResultSizeChars": 500000}})
    );
    assert_eq!(rpc("R3"), &json!({"jsonrpc": "2.0", "result": {}}));
    assert_eq!(rpc("R4")["error"]["code"], -32601);
    assert_eq!(rpc("R4")["id"], 2);
}

#[tokio::test]
async fn an_unknown_control_request_gets_an_error_reply() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    let other = json!({"type": "control_request", "request_id": "R9",
        "request": {"subtype": "can_use_tool", "tool_name": "x"}});
    script(&fake, "c", &[other]);
    emit(&mut process, "c").await;
    replied(&mut process, "R9").await;
    let lines = stdin(&fake);
    assert_eq!(reply(&lines, "R9")["response"]["subtype"], "error");
}

#[tokio::test]
async fn control_requests_are_served_while_nobody_polls() {
    let fake = fake();
    let process = fake.start().await.expect("start");
    script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
    process.send_user("emit c").expect("send");
    process.answer_tool("toolu_1", "out").expect("answer");
    served(&fake).await;
}

#[tokio::test]
async fn a_call_behind_many_unread_messages_is_still_served() {
    let fake = fake();
    let process = fake.start().await.expect("start");
    let mut lines = vec![json!({"type": "note"}); 200];
    lines.push(call("R4", 2, "lookup", "toolu_1"));
    script(&fake, "c", &lines);
    process.send_user("emit c").expect("send");
    process.answer_tool("toolu_1", "out").expect("answer");
    // `next` is never called.
    served(&fake).await;
}

#[tokio::test]
async fn a_call_claude_gave_up_on_makes_its_answer_an_error() {
    for (name, cancel) in [
        (
            "control_cancel_request",
            json!({"type": "control_cancel_request", "request_id": "R4"}),
        ),
        (
            "notifications/cancelled",
            mcp(
                "R5",
                json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                    "params": {"requestId": 2}}),
            ),
        ),
    ] {
        let fake = fake();
        let mut process = fake.start().await.expect("start");
        script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
        script(&fake, "x", &[cancel]);
        emit(&mut process, "c").await;
        emit(&mut process, "x").await;
        let result = process.answer_tool("toolu_1", "out");
        assert!(
            matches!(&result, Err(Error::CallCancelled(id)) if id == "toolu_1"),
            "{name}: {result:?}"
        );
        // Other calls are unaffected.
        process.answer_tool("toolu_2", "fine").expect("answer");
    }
}

#[tokio::test]
async fn a_call_that_comes_again_after_a_cancellation_stays_cancelled() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    let cancel = json!({"type": "control_cancel_request", "request_id": "R4"});
    script(&fake, "c", &[call("R4", 2, "lookup", "toolu_1")]);
    script(&fake, "x", &[cancel]);
    script(&fake, "d", &[call("R7", 5, "lookup", "toolu_1")]);
    emit(&mut process, "c").await;
    emit(&mut process, "x").await;
    emit(&mut process, "d").await;
    // The answer is refused, not held for a call nobody waits on: the caller replaces the process.
    assert!(matches!(
        process.answer_tool("toolu_1", "again"),
        Err(Error::CallCancelled(_))
    ));
    assert!(stdin(&fake).iter().all(|l| l["type"] != "control_response"));
}

#[tokio::test]
async fn a_second_call_for_a_held_id_takes_over_and_the_first_is_not_answered() {
    let fake = fake();
    let mut process = fake.start().await.expect("start");
    script(
        &fake,
        "c",
        &[
            call("R4", 2, "lookup", "toolu_1"),
            call("R5", 3, "lookup", "toolu_1"),
        ],
    );
    emit(&mut process, "c").await;
    process.answer_tool("toolu_1", "out").expect("answer");
    replied(&mut process, "R5").await;
    let lines = stdin(&fake);
    assert_eq!(text_of(reply(&lines, "R5")), "out");
    assert!(lines.iter().all(|l| l["response"]["request_id"] != "R4"));
}

#[test]
fn tool_names_are_prefixed_with_their_server() {
    assert_eq!(claude_agent::tool_prefix("miso"), "mcp__miso__");
}
