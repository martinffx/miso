use super::*;

#[test]
fn parse_response_event_maps_text_delta() {
    let event = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.output_text.delta","delta":"hello"}"#,
    )
    .unwrap();

    assert_eq!(event, Some(ProviderEvent::TextDelta("hello".to_string())));
}

#[test]
fn parse_response_event_maps_reasoning_summary_delta() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.reasoning.delta","item_id":"rs_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_reasoning_summary_text_done() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.output_item.added","item":{"type":"message"}}"#,
    )
    .unwrap();

    assert_eq!(event, None);
}

#[test]
fn parse_response_event_rejects_output_item_added_without_item() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.output_item.added"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_call_id() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.output_item.added","item":{"id":"fc_1","type":"function_call","name":"read_file"}}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_item_id() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_1","name":"read_file"}}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_start_without_name() {
    let err = parse_response_event(
        test_policy().provider_label,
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
        let err = parse_response_event(test_policy().provider_label, event).unwrap_err();

        assert!(matches!(err, ProviderError::Parse(_)));
    }
}

#[test]
fn parse_response_event_maps_function_call_arguments_delta() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.delta","delta":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_delta_without_delta() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.delta","item_id":"fc_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_delta_with_empty_item_id() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.delta","item_id":"","delta":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_function_call_arguments_done() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.done","arguments":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_done_without_arguments() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.done","item_id":"fc_1"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_rejects_function_call_arguments_done_with_empty_item_id() {
    let err = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.function_call_arguments.done","item_id":"","arguments":"{}"}"#,
    )
    .unwrap_err();

    assert!(matches!(err, ProviderError::Parse(_)));
}

#[test]
fn parse_response_event_maps_completed() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.failed","response":{"error":{"message":"denied","code":"nope"}}}"#,
    )
    .unwrap();

    assert_eq!(
        event,
        Some(ProviderEvent::Error(ProviderError::Api {
            message: "denied".to_string(),
            status_code: None,
            error_code: Some("nope".to_string()),
        }))
    );
}

fn api_error(message: &str, error_code: Option<&str>) -> Option<ProviderEvent> {
    Some(ProviderEvent::Error(ProviderError::Api {
        message: message.to_string(),
        status_code: None,
        error_code: error_code.map(str::to_string),
    }))
}

#[test]
fn parse_response_event_keeps_message_when_failed_code_is_numeric() {
    // Proxied upstreams (OpenRouter) send numeric error codes; the upstream
    // message must survive instead of becoming a serde type error.
    let event = parse_response_event(
        test_policy().provider_label,
        r#"{"type":"response.failed","response":{"error":{"message":"upstream","code":502}}}"#,
    )
    .unwrap();

    assert_eq!(event, api_error("upstream", Some("502")));
}

#[test]
fn parse_response_event_accepts_bare_string_error() {
    let event = parse_response_event(
        test_policy().provider_label,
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
            parse_response_event(test_policy().provider_label, data).unwrap(),
            expected,
            "{data}"
        );
    }
}

#[test]
fn parse_response_event_ignores_loosely_typed_diagnostic_fields() {
    let event = parse_response_event(
        test_policy().provider_label,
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
        test_policy().provider_label,
        r#"{"type":"response.output_text.delta","delta":7}"#,
    )
    .unwrap();

    assert_eq!(event, None);
}

#[test]
fn parse_response_event_maps_max_output_truncation_to_length_stop() {
    let event = parse_response_event(
        test_policy().provider_label,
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
