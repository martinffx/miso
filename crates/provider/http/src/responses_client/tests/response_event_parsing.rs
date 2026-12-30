use super::*;
use miso_core::provider::types::{MicroUsd, ProviderUsage, TokenCounts};

/// The event alone; `process_sse_messages` covers the usage beside it.
fn parse_response_event(label: &str, data: &str) -> Result<Option<ProviderEvent>, ProviderError> {
    super::parse_response_event(label, data).map(|(event, _)| event)
}

#[test]
fn parse_response_event_maps_text_delta() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_text.delta","delta":"hello"}"#,
    )
    .unwrap();

    assert_eq!(event, Some(ProviderEvent::TextDelta("hello".to_string())));
}

#[test]
fn parse_response_event_maps_reasoning_summary_delta() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning_summary_text.delta","item_id":"rs_1","delta":"checking"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "checking".to_string(),
        })
    );
}

#[test]
fn parse_response_event_maps_raw_reasoning_delta() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning.delta","item_id":"rs_1","delta":"checking inputs"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningTextDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "checking inputs".to_string(),
        })
    );
}

#[test]
fn parse_response_event_rejects_raw_reasoning_delta_without_delta() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning.delta","item_id":"rs_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_reasoning_summary_text_done() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning_summary_text.done","item_id":"rs_1","output_index":0,"summary_index":0,"text":"checked"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "checked".to_string(),
        })
    );
}

#[test]
fn parse_response_event_maps_reasoning_summary_text_done_delta_fallback() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning_summary_text.done","item_id":"rs_1","delta":"checked"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "checked".to_string(),
        })
    );
}

#[test]
fn parse_response_event_maps_started_reasoning_item() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"id":"rs_1","type":"reasoning","summary":[],"content":[]}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningStarted {
            provider_id: Some("rs_1".to_string()),
        })
    );
}

#[test]
fn parse_response_event_maps_completed_reasoning_item() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.done","item":{"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"checked"}],"content":[{"type":"reasoning_text","text":"visible"}],"encrypted_content":"encrypted"}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: Some("rs_1".to_string()),
            summaries: vec!["checked".to_string()],
            content: vec!["visible".to_string()],
            encrypted_content: Some("encrypted".to_string()),
        }))
    );
}

#[test]
fn parse_response_event_maps_completed_function_call_item() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.done","item":{"id":"fc_1","type":"function_call","arguments":"{\"path\":\"README.md\"}"}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ToolCallArgumentsDone {
            item_id: "fc_1".to_string(),
            arguments: "{\"path\":\"README.md\"}".to_string(),
        })
    );
}

#[test]
fn parse_response_event_maps_function_call_start() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"read_file"}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ToolCallStarted {
            item_id: "fc_1".to_string(),
            call_id: "call_1".to_string(),
            name: "read_file".to_string(),
        })
    );
}

#[test]
fn parse_response_event_ignores_non_function_call_output_item() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"type":"message"}}"#,
    )
    .unwrap();

    assert_eq!(event, None);
}

#[test]
fn parse_response_event_rejects_output_item_added_without_item() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_call_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"id":"fc_1","type":"function_call","name":"read_file"}}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_item_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_1","name":"read_file"}}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_name() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_item.added","item":{"id":"fc_1","type":"function_call","call_id":"call_1"}}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_with_empty_correlation_ids() {
    for event in [
        r#"{"type":"response.output_item.added","item":{"id":"","type":"function_call","call_id":"call_1","name":"read_file"}}"#,
        r#"{"type":"response.output_item.added","item":{"id":"fc_1","type":"function_call","call_id":"","name":"read_file"}}"#,
    ] {
        let err = parse_response_event(test_policy().provider_label.as_str(), event).unwrap_err();

        assert!(matches!(err, ProviderError::Parse(_)));
    }
}

#[test]
fn parse_response_event_maps_function_call_arguments_delta() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"path\":\""}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ToolCallArgumentsDelta {
            item_id: "fc_1".to_string(),
            delta: "{\"path\":\"".to_string(),
        })
    );
}

#[test]
fn parse_response_event_rejects_function_call_arguments_delta_without_item_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.delta","delta":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_delta_without_delta() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_delta_with_empty_item_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.delta","item_id":"","delta":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_function_call_arguments_done() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.done","item_id":"fc_1","name":"read_file","arguments":"{\"path\":\"README.md\"}"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ToolCallArgumentsDone {
            item_id: "fc_1".to_string(),
            arguments: "{\"path\":\"README.md\"}".to_string(),
        })
    );
}

#[test]
fn parse_response_event_rejects_function_call_arguments_done_without_item_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.done","arguments":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_done_without_arguments() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.done","item_id":"fc_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_done_with_empty_item_id() {
    let err = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.function_call_arguments.done","item_id":"","arguments":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_completed() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.completed","response":{"id":"resp_1"}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
}

#[test]
fn parse_response_event_maps_failed() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.failed","response":{"error":{"message":"denied","code":"nope"}}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Error(ProviderError::Api {
            message: "denied".to_string(),
            status_code: None,
            error_code: Some("nope".to_string()),
            refusal: None,
        }))
    );
}

fn api_error(message: &str, error_code: Option<&str>) -> Option<ProviderEvent> {
    Some(ProviderEvent::Error(ProviderError::Api {
        message: message.to_string(),
        status_code: None,
        error_code: error_code.map(str::to_string),
        refusal: None,
    }))
}

#[test]
fn parse_response_event_keeps_message_when_failed_code_is_numeric() {
    // Proxied upstreams (OpenRouter) send numeric error codes; the upstream
    // message must survive instead of becoming a serde type error.
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.failed","response":{"error":{"message":"upstream","code":502}}}"#,
    )
    .unwrap();

    assert_eq!(event, api_error("upstream", Some("502")));
}

#[test]
fn parse_response_event_accepts_bare_string_error() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.failed","error":"boom"}"#,
    )
    .unwrap();

    assert_eq!(event, api_error("boom", None));
}

#[test]
fn parse_response_event_maps_stream_error_event() {
    for (data, expected) in [
        (
            r#"{"type":"error","code":"rate_limit_exceeded","message":"slow down","param":null}"#,
            api_error("slow down", Some("rate_limit_exceeded")),
        ),
        (
            r#"{"type":"error","error":{"message":"nested","code":429}}"#,
            api_error("nested", Some("429")),
        ),
    ] {
        assert_eq!(
            parse_response_event(test_policy().provider_label.as_str(), data).unwrap(),
            expected,
            "{data}"
        );
    }
}

#[test]
fn parse_response_event_ignores_loosely_typed_diagnostic_fields() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.reasoning_summary_text.delta","item_id":"rs_1","output_index":"0","summary_index":-1,"delta":"thinking"}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("rs_1".to_string()),
            delta: "thinking".to_string(),
        })
    );
}

#[test]
fn parse_response_event_skips_text_delta_with_non_string_delta() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.output_text.delta","delta":7}"#,
    )
    .unwrap();

    assert_eq!(event, None);
}

#[test]
fn parse_response_event_maps_max_output_truncation_to_length_stop() {
    let event = parse_response_event(
        test_policy().provider_label.as_str(),
        r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Done {
            stop_reason: StopReason::Length,
        })
    );
}

fn sse_events(data: &str) -> Vec<ProviderEvent> {
    let mut decoder = SseDecoder::default();
    process_sse_messages(
        &mut decoder,
        format!("data: {data}\n\n").as_bytes(),
        &test_policy(),
    )
    .unwrap()
}

fn usage(input: u64, cached: u64, output: u64, billed: Option<u64>) -> ProviderEvent {
    ProviderEvent::Usage(ProviderUsage {
        tokens: TokenCounts {
            input,
            cached,
            output,
        },
        billed: billed.map(MicroUsd),
    })
}

fn end_turn() -> ProviderEvent {
    ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }
}

#[test]
fn completed_with_nested_usage_yields_usage_then_done() {
    let events = sse_events(
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":1200,"input_tokens_details":{"cached_tokens":800},"output_tokens":300,"output_tokens_details":{"reasoning_tokens":120}}}}"#,
    );

    assert_eq!(events, vec![usage(1200, 800, 300, None), end_turn()]);
}

#[test]
fn flat_usage_is_read() {
    let events = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":10,"output_tokens":5}}"#,
    );

    assert_eq!(events, vec![usage(10, 0, 5, None), end_turn()]);
}

#[test]
fn done_event_with_usage_yields_usage_then_done() {
    let events = sse_events(
        r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":5}}}"#,
    );

    assert_eq!(events, vec![usage(10, 0, 5, None), end_turn()]);
}

#[test]
fn incomplete_max_tokens_with_usage_yields_usage_then_length_done() {
    let events = sse_events(
        r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":10,"output_tokens":5}}}"#,
    );

    assert_eq!(
        events,
        vec![
            usage(10, 0, 5, None),
            ProviderEvent::Done {
                stop_reason: StopReason::Length,
            },
        ]
    );
}

#[test]
fn failed_with_usage_yields_usage_then_error() {
    let events = sse_events(
        r#"{"type":"response.failed","response":{"error":{"message":"denied"},"usage":{"input_tokens":10,"output_tokens":0}}}"#,
    );

    assert_eq!(events.len(), 2);
    assert_eq!(events[0], usage(10, 0, 0, None));
    assert!(matches!(events[1], ProviderEvent::Error(_)));
}

#[test]
fn non_length_incomplete_with_usage_yields_usage_then_error() {
    let events = sse_events(
        r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"content_filter"},"usage":{"input_tokens":10,"output_tokens":5}}}"#,
    );

    assert_eq!(events.len(), 2);
    assert_eq!(events[0], usage(10, 0, 5, None));
    assert!(matches!(events[1], ProviderEvent::Error(_)));
}

#[test]
fn stream_error_event_carries_no_usage() {
    let events = sse_events(
        r#"{"type":"error","message":"boom","usage":{"input_tokens":10,"output_tokens":5}}"#,
    );

    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], ProviderEvent::Error(_)));
}

#[test]
fn missing_or_malformed_usage_yields_todays_events() {
    for body in [
        r#"{"type":"response.completed"}"#,
        r#"{"type":"response.completed","response":{"usage":null}}"#,
        r#"{"type":"response.completed","response":{"usage":"lots"}}"#,
        r#"{"type":"response.completed","response":{"usage":{"output_tokens":5}}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":5}}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":-5,"output_tokens":5}}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":1.5,"output_tokens":5}}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":"5","output_tokens":5}}}"#,
    ] {
        assert_eq!(sse_events(body), vec![end_turn()], "{body}");
    }
}

#[test]
fn openrouter_cost_becomes_billed_micro_usd() {
    let events = sse_events(
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":10,"output_tokens":5,"cost":0.00042}}}"#,
    );

    assert_eq!(events, vec![usage(10, 0, 5, Some(420)), end_turn()]);
}

#[test]
fn cost_is_rounded_to_nearest_micro_usd() {
    let events = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":1,"output_tokens":1,"cost":0.0000015}}"#,
    );

    assert_eq!(events, vec![usage(1, 0, 1, Some(2)), end_turn()]);
}

#[test]
fn byok_upstream_cost_is_added_to_the_billed_cost() {
    let events = sse_events(
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":10,"output_tokens":5,"cost":0.00042,"is_byok":true,"cost_details":{"upstream_inference_cost":0.0058}}}}"#,
    );

    assert_eq!(events, vec![usage(10, 0, 5, Some(6220)), end_turn()]);
}

#[test]
fn flat_byok_upstream_cost_is_added_too() {
    let events = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":10,"output_tokens":5,"cost":0.00042,"is_byok":true,"cost_details":{"upstream_inference_cost":0.0058}}}"#,
    );

    assert_eq!(events, vec![usage(10, 0, 5, Some(6220)), end_turn()]);
}

#[test]
fn non_byok_upstream_cost_is_ignored() {
    for byok in ["false", "null", "\"true\"", "1"] {
        let body = format!(
            r#"{{"type":"response.completed","usage":{{"input_tokens":10,"output_tokens":5,"cost":0.00042,"is_byok":{byok},"cost_details":{{"upstream_inference_cost":0.0058}}}}}}"#
        );
        assert_eq!(
            sse_events(&body),
            vec![usage(10, 0, 5, Some(420)), end_turn()],
            "{byok}"
        );
    }
    let absent = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":10,"output_tokens":5,"cost":0.00042,"cost_details":{"upstream_inference_cost":0.0058}}}"#,
    );
    assert_eq!(absent, vec![usage(10, 0, 5, Some(420)), end_turn()]);
}

#[test]
fn byok_with_a_malformed_or_negative_upstream_cost_is_billed_the_cost_alone() {
    for upstream in ["-0.5", "\"free\"", "null"] {
        let body = format!(
            r#"{{"type":"response.completed","usage":{{"input_tokens":10,"output_tokens":5,"cost":0.00042,"is_byok":true,"cost_details":{{"upstream_inference_cost":{upstream}}}}}}}"#
        );
        assert_eq!(
            sse_events(&body),
            vec![usage(10, 0, 5, Some(420)), end_turn()],
            "{upstream}"
        );
    }
    let missing = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":10,"output_tokens":5,"cost":0.00042,"is_byok":true}}"#,
    );
    assert_eq!(missing, vec![usage(10, 0, 5, Some(420)), end_turn()]);
}

#[test]
fn negative_or_non_numeric_cost_is_absent() {
    for cost in ["-0.5", "\"free\"", "null"] {
        let body = format!(
            r#"{{"type":"response.completed","usage":{{"input_tokens":10,"output_tokens":5,"cost":{cost}}}}}"#
        );
        assert_eq!(
            sse_events(&body),
            vec![usage(10, 0, 5, None), end_turn()],
            "{cost}"
        );
    }
}

#[test]
fn cached_tokens_above_input_are_capped() {
    let events = sse_events(
        r#"{"type":"response.completed","usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":50},"output_tokens":5}}"#,
    );

    assert_eq!(events, vec![usage(10, 10, 5, None), end_turn()]);
}
