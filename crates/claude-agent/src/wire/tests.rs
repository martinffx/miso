//! Parsing through the public interface, over recorded sessions and hand-written lines.

use super::*;
use std::path::Path;

/// Every line Claude Code wrote in a recording (the rest is Miso's side and notes).
fn claude_lines(file: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(file);
    let text = std::fs::read_to_string(path).expect("fixture");
    text.lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("fixture line"))
        .filter(|l| l["from"] == "claude")
        .map(|l| l["message"].to_string())
        .collect()
}

fn recorded(file: &str) -> Vec<Message> {
    claude_lines(file)
        .iter()
        .map(|l| Message::parse(l).expect(l))
        .collect()
}

const FIXTURES: [&str; 8] = [
    "error-429.jsonl",
    "error-result.jsonl",
    "logged-out.jsonl",
    "long-wait.jsonl",
    "replay.jsonl",
    "steering.jsonl",
    "text-thinking.jsonl",
    "two-tools.jsonl",
];

#[test]
fn every_recorded_line_parses() {
    for file in FIXTURES {
        assert!(!recorded(file).is_empty(), "{file}");
    }
}

#[test]
fn recorded_stream_has_text_thinking_and_tool_input() {
    let events: Vec<_> = FIXTURES
        .iter()
        .flat_map(|f| recorded(f))
        .filter_map(|m| match m {
            Message::StreamEvent(e) => Some(e),
            _ => None,
        })
        .collect();
    let has = |f: fn(&StreamEvent) -> bool| events.iter().any(f);
    assert!(has(|e| matches!(
        e,
        StreamEvent::Delta {
            delta: Delta::Text { .. },
            ..
        }
    )));
    assert!(has(|e| matches!(
        e,
        StreamEvent::Delta {
            delta: Delta::Thinking { .. },
            ..
        }
    )));
    assert!(has(|e| matches!(
        e,
        StreamEvent::Delta {
            delta: Delta::InputJson { .. },
            ..
        }
    )));
    assert!(has(|e| matches!(
        e,
        StreamEvent::Delta {
            delta: Delta::Other,
            ..
        }
    )));
    assert!(has(|e| matches!(
        e,
        StreamEvent::BlockStart {
            block: BlockStart::ToolUse { .. },
            ..
        }
    )));
    assert!(has(|e| matches!(e, StreamEvent::MessageStart { .. })));
    assert!(has(|e| matches!(e, StreamEvent::MessageStop)));
    assert!(has(|e| {
        matches!(e, StreamEvent::MessageDelta { stop_reason: Some(r), usage: Some(u) } if r == "tool_use" && u.output_tokens > 0)
    }));
}

#[test]
fn tool_requests_carry_the_request_id_and_mcp_message() {
    let requests: Vec<_> = recorded("two-tools.jsonl")
        .into_iter()
        .filter_map(|m| match m {
            Message::ControlRequest(r) => Some(r),
            _ => None,
        })
        .collect();
    assert!(!requests.is_empty());
    for r in &requests {
        assert!(!r.request_id.is_empty());
        let ControlBody::McpMessage {
            server_name,
            message,
        } = &r.body
        else {
            panic!("{r:?}")
        };
        assert_eq!(server_name, "miso");
        assert_eq!(message["jsonrpc"], "2.0");
    }
}

fn initialized(file: &str) -> Initialized {
    recorded(file)
        .into_iter()
        .find_map(|m| match m {
            Message::Initialized(i) => Some(i),
            _ => None,
        })
        .expect("initialize reply")
}

#[test]
fn login_state_comes_from_the_account() {
    let plan = initialized("text-thinking.jsonl");
    assert_eq!(plan.login, Login::LoggedIn);
    assert_eq!(plan.version.as_deref(), Some("2.1.350"));
    assert_eq!(initialized("logged-out.jsonl").login, Login::LoggedOut);
    // An API key in the environment counts as logged in.
    assert_eq!(initialized("error-429.jsonl").login, Login::LoggedIn);
}

#[test]
fn initialized_debug_cannot_leak_the_email() {
    let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"i","response":{"account":{"email":"secret@example.com","subscriptionType":"Claude Max"},"claude_code_version":"2.1.350"}}}"#;
    let msg = Message::parse(line).unwrap();
    assert!(matches!(&msg, Message::Initialized(i) if i.login == Login::LoggedIn));
    assert!(!format!("{msg:?}").contains("secret"));
}

#[test]
fn a_reply_without_an_account_is_a_plain_control_response() {
    let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"r","response":{}}}"#;
    let Message::ControlResponse(r) = Message::parse(line).unwrap() else {
        panic!()
    };
    assert_eq!((r.request_id.as_str(), r.result), ("r", Ok(())));
    let line = r#"{"type":"control_response","response":{"subtype":"error","request_id":"r","error":"nope"}}"#;
    let Message::ControlResponse(r) = Message::parse(line).unwrap() else {
        panic!()
    };
    assert_eq!(r.result, Err("nope".into()));
}

#[test]
fn turn_results_report_api_failures() {
    let results: Vec<_> = recorded("error-429.jsonl")
        .into_iter()
        .filter_map(|m| match m {
            Message::Result(r) => Some(r),
            _ => None,
        })
        .collect();
    let Some(TurnResult::Failure {
        api_error_status,
        message,
    }) = results.first()
    else {
        panic!("a failure")
    };
    assert_eq!(*api_error_status, Some(429));
    assert!(message.as_deref().unwrap().contains("429"));
    let ok = recorded("text-thinking.jsonl")
        .into_iter()
        .find_map(|m| match m {
            Message::Result(r) => Some(r),
            _ => None,
        });
    assert!(matches!(ok, Some(TurnResult::Success { .. })));
}

fn results(file: &str) -> Vec<TurnResult> {
    recorded(file)
        .into_iter()
        .filter_map(|m| match m {
            Message::Result(r) => Some(r),
            _ => None,
        })
        .collect()
}

#[test]
fn a_result_lists_the_user_messages_it_answers() {
    let [one] = results("text-thinking.jsonl").try_into().unwrap();
    let TurnResult::Success { user_message_uuids } = &one else {
        panic!("a success")
    };
    let uuids = user_message_uuids.as_deref().expect("listed");
    assert_eq!(uuids, ["00000000-0000-4000-8000-000000000001"]);
    assert!(one.answers(&uuids[0]));
    assert!(!one.answers("00000000-0000-4000-8000-000000000024"));
    // Text sent while tools waited is answered by the same result.
    let [steered] = results("steering.jsonl").try_into().unwrap();
    assert!(
        matches!(&steered, TurnResult::Success { user_message_uuids: Some(u) } if u.len() == 2)
    );
    assert!(steered.answers("00000000-0000-4000-8000-000000000024"));
}

#[test]
fn a_result_that_lists_no_user_messages_answers_any() {
    for line in [
        r#"{"type":"result","is_error":false}"#,
        r#"{"type":"result","is_error":false,"user_message_uuids":null}"#,
    ] {
        let Message::Result(result) = Message::parse(line).unwrap() else {
            panic!()
        };
        assert_eq!(
            result,
            TurnResult::Success {
                user_message_uuids: None
            },
            "{line}"
        );
        assert!(result.answers("U1"), "{line}");
    }
    // Listing none is a statement: it answers no text.
    let line = r#"{"type":"result","is_error":false,"user_message_uuids":[]}"#;
    let Message::Result(result) = Message::parse(line).unwrap() else {
        panic!()
    };
    assert!(!result.answers("U1"));
}

#[test]
fn a_failed_turn_without_a_result_text_reports_its_errors() {
    let text = |line: &str| match Message::parse(line).unwrap() {
        Message::Result(TurnResult::Failure { message, .. }) => message,
        other => panic!("{other:?}"),
    };
    let result = |extra: &str| format!(r#"{{"type":"result","is_error":true{extra}}}"#);
    assert_eq!(
        text(&result(r#","errors":["bad","worse"]"#)),
        Some("bad\nworse".into())
    );
    assert_eq!(
        text(&result(r#","result":"","errors":["bad"]"#)),
        Some("bad".into())
    );
    assert_eq!(
        text(&result(r#","result":"said","errors":["bad"]"#)),
        Some("said".into())
    );
    assert_eq!(text(&result(r#","errors":null"#)), None);
    assert_eq!(text(&result(r#","result":"","errors":[]"#)), None);
    assert_eq!(text(&result("")), None);
}

#[test]
fn assistant_errors_keep_their_kind() {
    let kinds: Vec<_> = recorded("error-result.jsonl")
        .into_iter()
        .filter_map(|m| match m {
            Message::Assistant { error } => error,
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["model_not_found"]);
}

#[test]
fn unknown_types_are_kept_by_type_and_subtype_only() {
    let line = r#"{"type":"rate_limit_event","rate_limit_info":{"secret":"prompt text"}}"#;
    let msg = Message::parse(line).unwrap();
    assert_eq!(
        msg,
        Message::Unknown(Unknown {
            kind: "rate_limit_event".into(),
            subtype: None
        })
    );
    let line = r#"{"type":"system","subtype":"status","body":"prompt text"}"#;
    let msg = Message::parse(line).unwrap();
    assert!(matches!(&msg, Message::Unknown(u) if u.subtype.as_deref() == Some("status")));
    assert!(!format!("{msg:?}").contains("prompt text"));
}

#[test]
fn unknown_stream_events_and_deltas_are_tolerated() {
    let event = r#"{"type":"stream_event","event":{"type":"future_event","x":1}}"#;
    assert_eq!(
        Message::parse(event).unwrap(),
        Message::StreamEvent(StreamEvent::Other)
    );
    let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"future_delta"}}}"#;
    let Message::StreamEvent(StreamEvent::Delta { delta, .. }) = Message::parse(delta).unwrap()
    else {
        panic!()
    };
    assert_eq!(delta, Delta::Other);
}

#[test]
fn an_unknown_control_request_keeps_its_request_id() {
    let line = r#"{"type":"control_request","request_id":"R9","request":{"subtype":"can_use_tool","tool_name":"x"}}"#;
    let Message::ControlRequest(r) = Message::parse(line).unwrap() else {
        panic!()
    };
    assert_eq!(r.request_id, "R9");
    assert_eq!(r.body, ControlBody::Other);
}

#[test]
fn a_cancelled_control_request_keeps_its_request_id() {
    let line = r#"{"type":"control_cancel_request","request_id":"R4"}"#;
    assert_eq!(
        Message::parse(line).unwrap(),
        Message::ControlCancel {
            request_id: "R4".into()
        }
    );
}

#[test]
fn malformed_lines_are_errors() {
    assert!(matches!(
        Message::parse("not json"),
        Err(ParseError::Json { .. })
    ));
    assert!(matches!(Message::parse(""), Err(ParseError::Json { .. })));
    assert!(matches!(
        Message::parse(r#"{"no":"type"}"#),
        Err(ParseError::Shape { .. })
    ));
    assert!(matches!(
        Message::parse("[1]"),
        Err(ParseError::Shape { .. })
    ));
}

#[test]
fn a_known_type_with_the_wrong_shape_is_an_error() {
    for line in [
        r#"{"type":"result","is_error":"yes"}"#,
        r#"{"type":"stream_event"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0}}"#,
        r#"{"type":"control_request","request":{"subtype":"mcp_message"}}"#,
        r#"{"type":"control_response","response":{"subtype":"success"}}"#,
    ] {
        assert!(
            matches!(Message::parse(line), Err(ParseError::Shape { .. })),
            "{line}"
        );
    }
}

#[test]
fn parse_errors_never_echo_the_line() {
    for line in [
        r#"{"type":"result","is_error":"SECRET-VALUE"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":"SECRET-VALUE","delta":{}}}"#,
        "SECRET-VALUE is not json",
        r#"{"type":"result","SECRET-VALUE": }"#,
    ] {
        let error = Message::parse(line).expect_err(line);
        assert!(!format!("{error} {error:?}").contains("SECRET"), "{line}");
        assert!(std::error::Error::source(&error).is_none(), "{line}");
    }
}
