use super::*;
use miso_core::provider::types::{ProviderReasoningItem, ProviderUsage, StopReason, TokenCounts};
use serde_json::Value;
use std::path::Path;

/// What Claude Code wrote in a recording of the crate's, parsed as the crate parses it.
fn recorded(file: &str) -> Vec<Message> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../claude-agent/tests/fixtures")
        .join(file);
    std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("fixture line"))
        .filter(|l| l["from"] == "claude")
        .map(|l| Message::parse(&l["message"].to_string()).expect("message"))
        .collect()
}

/// The events of each Provider Call, as the provider will make them: one mapper per call,
/// the next starting where the last finished.
fn calls(messages: impl IntoIterator<Item = Message>) -> Vec<Vec<ProviderEvent>> {
    let mut calls = vec![Vec::new()];
    let mut mapper = EventMapper::default();
    for message in messages {
        calls.last_mut().unwrap().extend(mapper.on_message(message));
        if mapper.is_finished() {
            calls.push(Vec::new());
            mapper = EventMapper::default();
        }
    }
    calls.retain(|call| !call.is_empty());
    calls
}

fn lines(lines: &[&str]) -> Vec<Message> {
    lines.iter().map(|l| Message::parse(l).expect(l)).collect()
}

fn event(json: &str) -> String {
    format!(r#"{{"type":"stream_event","event":{json}}}"#)
}

fn text_message(stop_reason: &str, text: &str) -> Vec<String> {
    vec![
        event(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
        ),
        event(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        event(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}}"#
        )),
        event(r#"{"type":"content_block_stop","index":0}"#),
        event(&format!(
            r#"{{"type":"message_delta","delta":{{"stop_reason":"{stop_reason}"}},"usage":{{"input_tokens":1,"output_tokens":5}}}}"#
        )),
        event(r#"{"type":"message_stop"}"#),
    ]
}

fn parsed(lines: &[String]) -> Vec<Message> {
    lines.iter().map(|l| Message::parse(l).expect(l)).collect()
}

const RESULT_OK: &str = r#"{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","result":"ok"}"#;

fn done(stop_reason: StopReason) -> ProviderEvent {
    ProviderEvent::Done { stop_reason }
}

#[test]
fn text_streams_as_text_deltas_and_ends_at_the_result() {
    let [call] = calls(recorded("text-thinking.jsonl")).try_into().unwrap();
    let text: String = call
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "12");
    assert!(matches!(
        call.as_slice(),
        [
            ..,
            ProviderEvent::Usage(_),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn
            }
        ]
    ));
}

#[test]
fn reasoning_has_a_summary_and_no_encrypted_content() {
    let [call] = calls(recorded("text-thinking.jsonl")).try_into().unwrap();
    assert_eq!(
        call[0],
        ProviderEvent::ReasoningStarted { provider_id: None }
    );
    let streamed: String = call
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ReasoningSummaryDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert!(!streamed.is_empty());
    let [ProviderEvent::ReasoningDone(item)] = call
        .iter()
        .filter(|e| matches!(e, ProviderEvent::ReasoningDone(_)))
        .collect::<Vec<_>>()[..]
    else {
        panic!("one reasoning item")
    };
    assert_eq!(
        item,
        &ProviderReasoningItem {
            provider_id: None,
            summaries: vec![streamed],
            content: Vec::new(),
            encrypted_content: None,
        }
    );
}

#[test]
fn a_tool_call_loses_the_server_prefix_and_ends_the_call_at_message_stop() {
    let calls = calls(recorded("two-tools.jsonl"));
    assert_eq!(calls.len(), 2, "the reply after the results is a new call");
    let first = &calls[0];
    let started: Vec<_> = first
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolCallStarted {
                item_id,
                call_id,
                name,
            } => Some((item_id.clone(), call_id.clone(), name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 2);
    for (item_id, call_id, name) in &started {
        assert!(item_id.starts_with("toolu_"));
        assert_eq!(item_id, call_id);
        assert_eq!(name, "lookup");
    }
    // Each call's arguments are the join of its deltas, and valid JSON.
    for (item, _, _) in &started {
        let joined: String = first
            .iter()
            .filter_map(|e| match e {
                ProviderEvent::ToolCallArgumentsDelta { item_id, delta } if item_id == item => {
                    Some(delta.as_str())
                }
                _ => None,
            })
            .collect();
        let done = first.iter().find_map(|e| match e {
            ProviderEvent::ToolCallArgumentsDone { item_id, arguments } if item_id == item => {
                Some(arguments.clone())
            }
            _ => None,
        });
        assert_eq!(done.as_deref(), Some(joined.as_str()));
        assert!(serde_json::from_str::<Value>(&joined).is_ok());
    }
    assert!(matches!(
        first.as_slice(),
        [.., ProviderEvent::Usage(_), ProviderEvent::Done { .. }]
    ));
    assert!(
        calls[1]
            .iter()
            .any(|e| matches!(e, ProviderEvent::TextDelta(_)))
    );
}

#[test]
fn a_tool_call_without_input_has_empty_object_arguments() {
    let messages = parsed(&[
        event(r#"{"type":"message_start","message":{}}"#),
        event(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"mcp__miso__todo"}}"#,
        ),
        event(r#"{"type":"content_block_stop","index":0}"#),
        event(r#"{"type":"message_stop"}"#),
    ]);
    let [call] = calls(messages).try_into().unwrap();
    assert_eq!(
        call,
        [
            ProviderEvent::ToolCallStarted {
                item_id: "toolu_1".into(),
                call_id: "toolu_1".into(),
                name: "todo".into()
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "toolu_1".into(),
                arguments: "{}".into()
            },
            done(StopReason::EndTurn),
        ]
    );
}

#[test]
fn interleaved_blocks_keep_their_own_state() {
    let messages = parsed(&[
        event(r#"{"type":"message_start","message":{}}"#),
        event(
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_a","name":"mcp__miso__read"}}"#,
        ),
        event(
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_b","name":"mcp__miso__other"}}"#,
        ),
        event(
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"b\":"}}"#,
        ),
        event(
            r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}"#,
        ),
        event(
            r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"2}"}}"#,
        ),
        event(r#"{"type":"content_block_stop","index":2}"#),
        event(r#"{"type":"content_block_stop","index":1}"#),
        event(r#"{"type":"message_stop"}"#),
    ]);
    let [call] = calls(messages).try_into().unwrap();
    let args: Vec<_> = call
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::ToolCallArgumentsDone { item_id, arguments } => {
                Some((item_id.as_str(), arguments.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(args, [("toolu_b", r#"{"b":2}"#), ("toolu_a", r#"{"a":1}"#)]);
}

#[test]
fn usage_counts_cache_reads_and_writes_as_input() {
    let [call] = calls(recorded("text-thinking.jsonl")).try_into().unwrap();
    let usage: Vec<_> = call
        .iter()
        .filter(|e| matches!(e, ProviderEvent::Usage(_)))
        .collect();
    assert_eq!(
        usage,
        [&ProviderEvent::Usage(ProviderUsage {
            tokens: TokenCounts {
                input: 2 + 2266 + 658,
                cached: 658,
                output: 181,
            },
            billed: None,
        })]
    );
}

fn failure(file: &str) -> ProviderError {
    let [call] = calls(recorded(file)).try_into().unwrap();
    let [ProviderEvent::Error(error)] = call.as_slice() else {
        panic!("only an error: {call:?}")
    };
    error.clone()
}

#[test]
fn a_usage_limit_keeps_claude_codes_message() {
    let ProviderError::Api {
        message,
        status_code,
        error_code,
        ..
    } = failure("error-429.jsonl")
    else {
        panic!("an API error")
    };
    assert_eq!(message, "API Error: Request rejected (429) · limit");
    assert_eq!(status_code, Some(429));
    assert_eq!(error_code.as_deref(), Some("rate_limit"));
}

#[test]
fn a_login_failure_keeps_claude_codes_message_and_says_how_to_log_in() {
    let ProviderError::Credential(message) = failure("logged-out.jsonl") else {
        panic!("a credential error")
    };
    assert!(message.contains("Not logged in · Please run /login"));
    assert!(message.contains("claude auth login"));
}

#[test]
fn another_api_failure_keeps_its_status_and_message() {
    let ProviderError::Api {
        message,
        status_code,
        error_code,
        ..
    } = failure("error-result.jsonl")
    else {
        panic!("an API error")
    };
    assert!(message.contains("nosuch-model"));
    assert_eq!(status_code, Some(404));
    assert_eq!(error_code.as_deref(), Some("model_not_found"));
}

#[test]
fn a_truncated_reply_is_a_length_stop() {
    let mut messages = parsed(&text_message("max_tokens", "cut"));
    messages.extend(lines(&[RESULT_OK]));
    let [call] = calls(messages).try_into().unwrap();
    assert_eq!(call.last(), Some(&done(StopReason::Length)));
}

#[test]
fn a_stop_other_than_the_known_ones_is_another_stop() {
    let stop_of = |stop_reason: &str| {
        let mut messages = parsed(&text_message(stop_reason, "x"));
        messages.extend(lines(&[RESULT_OK]));
        let [call] = calls(messages).try_into().unwrap();
        call.last().cloned()
    };
    assert_eq!(stop_of("refusal"), Some(done(StopReason::Other)));
    assert_eq!(stop_of("pause_turn"), Some(done(StopReason::Other)));
    assert_eq!(stop_of("end_turn"), Some(done(StopReason::EndTurn)));
    assert_eq!(stop_of("stop_sequence"), Some(done(StopReason::EndTurn)));
    assert_eq!(stop_of("tool_use"), Some(done(StopReason::EndTurn)));
}

fn usage(input: u64, output: u64) -> ProviderEvent {
    ProviderEvent::Usage(ProviderUsage {
        tokens: TokenCounts {
            input,
            cached: 0,
            output,
        },
        billed: None,
    })
}

#[test]
fn usage_is_reported_once_per_message_with_its_latest_counts_before_done() {
    let delta = |output| {
        event(&format!(
            r#"{{"type":"message_delta","delta":{{"stop_reason":"end_turn"}},"usage":{{"input_tokens":1,"output_tokens":{output}}}}}"#
        ))
    };
    let mut messages = parsed(&[
        event(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
        ),
        delta(5),
        delta(9),
        event(r#"{"type":"message_stop"}"#),
    ]);
    messages.extend(lines(&[RESULT_OK]));
    let [call] = calls(messages).try_into().unwrap();
    assert_eq!(call, [usage(1, 9), done(StopReason::EndTurn)]);
}

#[test]
fn a_message_cut_off_by_an_error_reports_no_usage() {
    let mut mapper = EventMapper::default();
    let mut events = Vec::new();
    for message in parsed(&text_message("end_turn", "cut")[..5]) {
        events.extend(mapper.on_message(message));
    }
    events.extend(mapper.on_error(&Error::Exited { code: Some(1) }));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ProviderEvent::Usage(_)))
    );
    assert!(matches!(events.last(), Some(ProviderEvent::Error(_))));
}

#[test]
fn a_reply_claude_code_continues_after_max_tokens_is_one_call() {
    let mut messages = parsed(&text_message("max_tokens", "one "));
    messages.extend(parsed(&text_message("end_turn", "two")));
    messages.extend(lines(&[RESULT_OK]));
    let [call] = calls(messages).try_into().unwrap();
    let text: String = call
        .iter()
        .filter_map(|e| match e {
            ProviderEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "one two");
    assert_eq!(
        call.iter()
            .filter(|e| matches!(e, ProviderEvent::Done { .. }))
            .count(),
        1
    );
    assert_eq!(call.last(), Some(&done(StopReason::EndTurn)));
}

#[test]
fn nothing_follows_the_end_of_a_call() {
    let mut mapper = EventMapper::default();
    let mut all = Vec::new();
    for message in recorded("two-tools.jsonl") {
        all.extend(mapper.on_message(message));
    }
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, ProviderEvent::Done { .. }))
            .count(),
        1
    );
    assert!(mapper.is_finished());
    assert!(mapper.on_error(&Error::Exited { code: Some(1) }).is_empty());
}

#[test]
fn a_turn_without_any_message_still_ends_the_call() {
    let mut mapper = EventMapper::default();
    let events = mapper.on_message(lines(&[RESULT_OK]).remove(0));
    assert_eq!(events, [done(StopReason::EndTurn)]);
}

fn result_for(uuids: &str, is_error: bool) -> Message {
    let line = format!(
        r#"{{"type":"result","subtype":"success","is_error":{is_error},"result":"x","user_message_uuids":{uuids}}}"#
    );
    lines(&[&line]).remove(0)
}

#[test]
fn a_result_for_an_older_text_goes_back_to_waiting_and_the_next_one_ends_the_call() {
    let mut mapper = EventMapper::answering(Some("U2".into()));
    assert!(mapper.on_message(result_for(r#"["U1"]"#, false)).is_empty());
    assert!(!mapper.is_finished());
    // The reply to the text still comes through.
    let events = parsed(&text_message("end_turn", "answer"))
        .into_iter()
        .flat_map(|message| mapper.on_message(message))
        .collect::<Vec<_>>();
    assert!(events.contains(&ProviderEvent::TextDelta("answer".into())));
    let events = mapper.on_message(result_for(r#"["U2"]"#, false));
    assert_eq!(events, [done(StopReason::EndTurn)]);
    assert!(mapper.is_finished());
}

#[test]
fn a_result_that_answers_the_text_or_lists_several_ends_the_call() {
    for uuids in [r#"["U2"]"#, r#"["U1","U2"]"#] {
        let mut mapper = EventMapper::answering(Some("U2".into()));
        let events = mapper.on_message(result_for(uuids, false));
        assert_eq!(events, [done(StopReason::EndTurn)], "{uuids}");
    }
}

#[test]
fn a_call_that_sent_no_text_ends_at_any_result() {
    let mut mapper = EventMapper::answering(None);
    let events = mapper.on_message(result_for(r#"["U1"]"#, false));
    assert_eq!(events, [done(StopReason::EndTurn)]);
}

#[test]
fn an_error_result_ends_the_call_whatever_it_names() {
    let mut mapper = EventMapper::answering(Some("U2".into()));
    let events = mapper.on_message(result_for(r#"["U1"]"#, true));
    assert!(matches!(events.as_slice(), [ProviderEvent::Error(_)]));
    assert!(mapper.is_finished());
}

#[test]
fn a_failure_of_several_lines_is_one_line() {
    let ProviderError::Internal(text) = provider_error(&Error::Rejected("bad\n  worse\n\n".into()))
    else {
        panic!("an internal error")
    };
    assert_eq!(text, "claude refused to start: bad; worse");

    let result =
        r#"{"type":"result","is_error":true,"errors":["bad","worse"],"api_error_status":500}"#;
    let events = EventMapper::default().on_message(lines(&[result]).remove(0));
    assert!(matches!(
        events.as_slice(),
        [ProviderEvent::Error(ProviderError::Api { message, .. })] if message == "bad; worse"
    ));
}

#[test]
fn a_process_failure_ends_the_call_with_an_error() {
    let mut mapper = EventMapper::default();
    let events = mapper.on_error(&Error::Exited { code: Some(2) });
    assert!(matches!(
        events.as_slice(),
        [ProviderEvent::Error(ProviderError::Internal(text))] if text == "claude exited with code 2"
    ));
    assert!(mapper.is_finished());
}

#[test]
fn setup_errors_say_how_to_fix_them() {
    let message = |error: Error| provider_error(&error).to_string();
    assert!(message(Error::ExecutableNotFound).contains("install Claude Code"));
    assert!(message(Error::LoggedOut).contains("claude auth login"));
    let old = message(Error::TooOld {
        found: Some("2.0.1".into()),
    });
    assert!(old.contains("claude update"));
    assert!(old.contains("2.1.340"), "{old}");
    assert!(matches!(
        provider_error(&Error::LoggedOut),
        ProviderError::Credential(_)
    ));
    assert!(matches!(
        provider_error(&Error::TooOld { found: None }),
        ProviderError::Configuration(_)
    ));
}
