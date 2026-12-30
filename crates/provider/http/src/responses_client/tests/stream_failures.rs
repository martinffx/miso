use super::*;
use miso_core::provider::types::{Refusal, RefusalReason};

#[test]
fn non_success_error_includes_status_and_code() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        &test_policy(),
        StatusCode::TOO_MANY_REQUESTS,
        &headers,
        r#"{"error":{"message":"rate limited","code":"too_many_requests"}}"#,
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 429 Too Many Requests [too_many_requests]"
                .to_string(),
            status_code: Some(429),
            error_code: Some("too_many_requests".to_string()),
            refusal: Some(Refusal {
                reason: RefusalReason::RateLimited,
                retry_after: None,
            }),
        }
    );
}

#[test]
fn non_success_error_omits_plain_text_body_from_user_message() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        &test_policy(),
        StatusCode::BAD_REQUEST,
        &headers,
        "plain upstream failure body",
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 400 Bad Request".to_string(),
            status_code: Some(400),
            error_code: None,
            refusal: None,
        }
    );
}

#[test]
fn same_chunk_delta_and_failed_event_preserves_partial_output() {
    let mut decoder = SseDecoder::default();
    let events = process_sse_messages(
        &mut decoder,
        b"data: {\"type\":\"response.content_part.delta\",\"delta\":{\"text\":\"hi\"}}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"denied\",\"code\":\"nope\"}}}\n\n",
        &test_policy(),
    )
    .unwrap();

    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("hi".to_string()),
            ProviderEvent::Error(ProviderError::Api {
                message: "denied".to_string(),
                status_code: None,
                error_code: Some("nope".to_string()),
                refusal: None,
            }),
        ]
    );
}

#[test]
fn same_chunk_delta_and_parse_error_preserves_partial_output() {
    let mut decoder = SseDecoder::default();
    let events = process_sse_messages(
        &mut decoder,
        b"data: {\"type\":\"response.content_part.delta\",\"delta\":{\"text\":\"hi\"}}\n\ndata: {not json}\n\n",
        &test_policy(),
    )
    .unwrap();

    assert!(matches!(
        events.as_slice(),
        [
            ProviderEvent::TextDelta(delta),
            ProviderEvent::Error(ProviderError::Parse(_))
        ] if delta == "hi"
    ));
}

#[test]
fn mixed_events_preserve_order_until_completion() {
    let mut decoder = SseDecoder::default();
    let events = process_sse_messages(
        &mut decoder,
        b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs_1\",\"delta\":\"checking inputs\"}\n\ndata: {\"type\":\"response.reasoning.delta\",\"item_id\":\"rs_1\",\"delta\":\"raw reasoning\"}\n\ndata: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"path\\\":\\\"\"}\n\ndata: {\"type\":\"response.function_call_arguments.done\",\"item_id\":\"fc_1\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"README.md\\\"}\"}\n\ndata: {\"type\":\"response.output_item.done\",\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"arguments\":\"{\\\"path\\\":\\\"README.md\\\"}\"}}\n\ndata: {\"type\":\"response.completed\"}\n\n",
        &test_policy(),
    )
    .unwrap();

    assert_eq!(
        events,
        vec![
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "checking inputs".to_string(),
            },
            ProviderEvent::ReasoningTextDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "raw reasoning".to_string(),
            },
            ProviderEvent::ToolCallStarted {
                item_id: "fc_1".to_string(),
                call_id: "call_1".to_string(),
                name: "read_file".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fc_1".to_string(),
                delta: "{\"path\":\"".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "fc_1".to_string(),
                arguments: "{\"path\":\"README.md\"}".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "fc_1".to_string(),
                arguments: "{\"path\":\"README.md\"}".to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]
    );
}

#[test]
fn tool_events_before_failure_are_preserved() {
    let mut decoder = SseDecoder::default();
    let events = process_sse_messages(
        &mut decoder,
        b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs_1\",\"delta\":\"checking inputs\"}\n\ndata: {\"type\":\"response.output_item.added\",\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\"}}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"denied\"}}}\n\n",
        &test_policy(),
    )
    .unwrap();

    assert_eq!(
        events,
        vec![
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "checking inputs".to_string(),
            },
            ProviderEvent::ToolCallStarted {
                item_id: "fc_1".to_string(),
                call_id: "call_1".to_string(),
                name: "read_file".to_string(),
            },
            ProviderEvent::Error(ProviderError::Api {
                message: "denied".to_string(),
                status_code: None,
                error_code: None,
                refusal: None,
            }),
        ]
    );
}
