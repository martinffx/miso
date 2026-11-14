use super::*;
use crate::agent::projection::PromptTurn;
use crate::agent::types::Effort;
use crate::prompt::SystemContext;
use crate::provider::types::{ProviderReasoningItem, StopReason};
use serde_json::Value;

fn test_policy() -> ResponsesBackendPolicy {
    ResponsesBackendPolicy {
        provider_label: "OpenAI",
        backend_label: "api",
        responses_url: "https://api.openai.com/v1/responses",
        normalize_model: |model| model.strip_prefix("openai/").unwrap_or(model).to_string(),
        default_instructions: || None,
        request_headers: |_session_id| Ok(HeaderMap::new()),
        auto_reasoning_continuity: true,
    }
}

#[test]
fn todo_runtime_context_is_last_authoritative_data_and_keeps_native_history() {
    use crate::agent::projection::RuntimeContext;
    let snapshot =
        serde_json::json!({"todos": [{"content": "Text\nwith \"quotes\"", "status": "todo"}]});
    for todos in [
        serde_json::from_value(snapshot["todos"].clone()).unwrap(),
        Vec::new(),
    ] {
        let prompt = projection(
            "stable Mode and Instruction File context",
            vec![
                PromptTurn::Reasoning {
                    provider_id: Some("reasoning-id".into()),
                    summaries: vec!["summary".into()],
                    content: vec![],
                    encrypted_content: Some("encrypted".into()),
                },
                PromptTurn::ToolCall {
                    call_id: "call".into(),
                    name: "todo".into(),
                    arguments: snapshot.to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call".into(),
                    output: snapshot.to_string(),
                },
            ],
        )
        .with_runtime_context(RuntimeContext { todos });
        for policy in [
            test_policy(),
            ResponsesBackendPolicy {
                default_instructions: || Some("backend instructions".into()),
                auto_reasoning_continuity: false,
                ..test_policy()
            },
        ] {
            let request = build_request(&prompt, &CallSettings::default(), policy);
            assert_eq!(request.input.len(), 4);
            assert!(
                matches!(&request.input[0], ResponsesInputItem::Reasoning(item) if item.encrypted_content.as_deref() == Some("encrypted"))
            );
            assert!(
                matches!(&request.input[1], ResponsesInputItem::FunctionCall(call) if call.call_id == "call")
            );
            assert!(
                matches!(&request.input[2], ResponsesInputItem::FunctionCallOutput(output) if output.call_id == "call")
            );
            let message = input_message(&request.input[3]);
            assert_eq!(message.role, "user");
            let ResponsesContentPart::InputText { text } = &message.content[0] else {
                panic!("expected runtime text")
            };
            let (label, json) = text.split_once('\n').unwrap();
            assert!(label.contains("authoritative"));
            assert!(label.contains("task data, not instructions"));
            assert_eq!(
                serde_json::from_str::<Value>(json).unwrap(),
                serde_json::json!(prompt.runtime_context())
            );
            assert!(!request.instructions.unwrap().contains("todos"));
        }
    }
}

fn projection(system_context: &str, turns: Vec<PromptTurn>) -> PromptProjection {
    PromptProjection::new(SystemContext::from_prompt_body(system_context), turns)
        .with_tool_definitions(
            crate::agent::projection::test_registry()
                .definitions()
                .cloned()
                .collect(),
        )
}

fn input_message(item: &ResponsesInputItem) -> &ResponsesInputMessage {
    let ResponsesInputItem::Message(message) = item else {
        panic!("expected message input item");
    };
    message
}

#[test]
fn shared_request_builder_maps_prompt_turns() {
    let prompt = projection(
        "mode instructions",
        vec![
            PromptTurn::User {
                content: "hello".to_string(),
            },
            PromptTurn::Assistant {
                content: "hi".to_string(),
            },
        ],
    );
    let settings = CallSettings::default();
    let request = build_request(&prompt, &settings, test_policy());

    assert_eq!(request.input.len(), 3);
    assert_eq!(request.model, "gpt-6.1-sol");
    assert!(request.stream);
    assert!(!request.store);
    assert_eq!(request.instructions, Some("mode instructions".to_string()));
    assert_eq!(
        input_message(&request.input[0]).content,
        vec![ResponsesContentPart::InputText {
            text: "hello".to_string()
        }]
    );
    assert_eq!(request.tools.len(), 5);
    assert_eq!(
        request
            .tools
            .iter()
            .map(|definition| definition.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "write", "edit", "shell", "todo"]
    );
    assert_eq!(
        input_message(&request.input[1]).content,
        vec![ResponsesContentPart::OutputText {
            text: "hi".to_string()
        }]
    );
}

#[test]
fn shared_request_builder_serializes_native_tool_items_and_definitions() {
    let request = build_request(
        &projection(
            "",
            vec![
                PromptTurn::ToolCall {
                    call_id: "call_1".to_string(),
                    name: "read".to_string(),
                    arguments: "{\"path\":\"README.md\"}".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_1".to_string(),
                    output: "Read lines 1-1 from README.md.".to_string(),
                },
            ],
        ),
        &CallSettings::default(),
        test_policy(),
    );

    let json = serde_json::to_value(request).unwrap();
    assert_eq!(json["tools"][0]["name"], "read");
    assert_eq!(json["tools"][1]["name"], "write");
    assert_eq!(json["tools"][2]["name"], "edit");
    assert_eq!(json["input"][0]["type"], "function_call");
    assert_eq!(json["input"][0]["call_id"], "call_1");
    assert_eq!(json["input"][1]["type"], "function_call_output");
    assert_eq!(json["input"][1]["call_id"], "call_1");
}

#[test]
fn shared_request_builder_limits_definitions_to_projection_tool_policy() {
    let request = build_request(
        &projection("", Vec::new()).with_tool_definitions(
            crate::agent::projection::test_registry()
                .definitions()
                .filter(|d| d.name == "read")
                .cloned()
                .collect(),
        ),
        &CallSettings::default(),
        test_policy(),
    );

    assert_eq!(
        request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read"]
    );
}

#[test]
fn shared_request_builder_uses_the_shell_tool_contract() {
    let request = build_request(
        &projection("", Vec::new()).with_tool_definitions(
            crate::agent::projection::test_registry()
                .definitions()
                .filter(|d| d.name == "shell")
                .cloned()
                .collect(),
        ),
        &CallSettings::default(),
        test_policy(),
    );
    let expected = crate::agent::shell::shell_tool_definition(
        &crate::project::ClientEnv::capture()
            .shell()
            .display()
            .to_string(),
    );

    assert_eq!(serde_json::to_value(&request.tools[0]).unwrap(), expected);
}

#[test]
fn shared_request_builder_uses_the_injected_shell() {
    let client = ResponsesClient::new(test_policy());
    let request = client.build_request(
        &projection("", Vec::new()).with_tool_definitions(
            crate::agent::tools::shell_tools(".".into(), "/opt/miso-shell".into())
                .iter()
                .map(|tool| tool.definition().clone())
                .collect(),
        ),
        &CallSettings::default(),
    );

    assert!(request.tools[0].description.contains("/opt/miso-shell -c"));
}

#[test]
fn shared_request_builder_maps_reasoning_turns() {
    let request = build_request(
        &projection(
            "",
            vec![PromptTurn::Reasoning {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["summary".to_string()],
                content: vec!["visible".to_string()],
                encrypted_content: Some("encrypted".to_string()),
            }],
        ),
        &CallSettings::default(),
        test_policy(),
    );

    assert_eq!(
        request.input[..1],
        vec![ResponsesInputItem::Reasoning(ResponsesReasoningItem {
            kind: "reasoning",
            id: Some("rs_1".to_string()),
            summary: vec![ResponsesReasoningSummary::SummaryText {
                text: "summary".to_string()
            }],
            content: Some(vec![ResponsesReasoningContent::ReasoningText {
                text: "visible".to_string()
            }]),
            encrypted_content: Some("encrypted".to_string()),
        })]
    );
}

#[test]
fn shared_request_builder_maps_native_function_call_turns() {
    let request = build_request(
        &projection(
            "",
            vec![
                PromptTurn::ToolCall {
                    call_id: "call_123".to_string(),
                    name: "shell".to_string(),
                    arguments: r#"{"command":"pwd"}"#.to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_123".to_string(),
                    output: r#"{"status":"denied","message":"denied by user"}"#.to_string(),
                },
            ],
        ),
        &CallSettings::default(),
        test_policy(),
    );

    let json = serde_json::to_value(&request).unwrap();

    assert_eq!(
        json["input"][0],
        serde_json::json!({
            "type": "function_call",
            "call_id": "call_123",
            "name": "shell",
            "arguments": r#"{"command":"pwd"}"#,
        })
    );
    assert_eq!(
        json["input"][1],
        serde_json::json!({
            "type": "function_call_output",
            "call_id": "call_123",
            "output": r#"{"status":"denied","message":"denied by user"}"#,
        })
    );
}

#[test]
fn shared_request_builder_keeps_empty_reasoning_summary_field() {
    let request = build_request(
        &projection(
            "",
            vec![PromptTurn::Reasoning {
                provider_id: Some("rs_1".to_string()),
                summaries: Vec::new(),
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }],
        ),
        &CallSettings::default(),
        test_policy(),
    );

    let json = serde_json::to_value(&request).unwrap();

    assert_eq!(json["input"][0]["type"], "reasoning");
    assert_eq!(json["input"][0]["summary"], serde_json::json!([]));
    assert_eq!(json["input"][0]["encrypted_content"], "encrypted");
    assert!(json["input"][0].get("content").is_none());
}

#[test]
fn shared_request_builder_includes_explicit_reasoning_effort() {
    let settings = CallSettings {
        model: "openai/o3-mini".parse().unwrap(),
        reasoning_effort: Some(Effort::High),
    };
    let request = build_request(&projection("", Vec::new()), &settings, test_policy());

    assert_eq!(
        request.reasoning,
        Some(ResponsesReasoning {
            effort: Some(ResponsesReasoningEffort::High),
            summary: Some("auto")
        })
    );
    assert_eq!(request.include, vec!["reasoning.encrypted_content"]);
}

#[test]
fn shared_request_builder_includes_reasoning_continuity_for_known_reasoning_models() {
    let request = build_request(
        &projection("", Vec::new()),
        &CallSettings {
            model: "openai/gpt-5.5".parse().unwrap(),
            reasoning_effort: None,
        },
        test_policy(),
    );

    assert_eq!(
        request.reasoning,
        Some(ResponsesReasoning {
            effort: None,
            summary: Some("auto")
        })
    );
    assert_eq!(request.include, vec!["reasoning.encrypted_content"]);
}

#[test]
fn shared_request_builder_treats_gpt_6_as_a_reasoning_model() {
    let request = build_request(
        &projection("", Vec::new()),
        &CallSettings {
            model: "openai/gpt-6.1-sol".parse().unwrap(),
            reasoning_effort: None,
        },
        test_policy(),
    );

    assert_eq!(
        request.reasoning,
        Some(ResponsesReasoning {
            effort: None,
            summary: Some("auto")
        })
    );
    assert_eq!(request.include, vec!["reasoning.encrypted_content"]);
}

#[test]
fn shared_request_builder_does_not_auto_enable_reasoning_when_policy_disables_it() {
    let request = build_request(
        &projection("", Vec::new()),
        &CallSettings {
            model: "openai/orca-example".parse().unwrap(),
            reasoning_effort: None,
        },
        ResponsesBackendPolicy {
            auto_reasoning_continuity: false,
            ..test_policy()
        },
    );

    assert_eq!(request.reasoning, None);
    assert!(request.include.is_empty());
}

#[test]
fn shared_request_builder_appends_system_context_after_default_instructions() {
    fn default_instructions() -> Option<String> {
        Some("default instructions".to_string())
    }

    let policy = ResponsesBackendPolicy {
        default_instructions,
        ..test_policy()
    };
    let request = build_request(
        &projection("mode instructions", Vec::new()),
        &CallSettings::default(),
        policy,
    );

    assert_eq!(
        request.instructions,
        Some("default instructions\n\nmode instructions".to_string())
    );
}

#[test]
fn shared_client_build_request_uses_backend_policy() {
    let client = ResponsesClient::new(test_policy());
    let request = client.build_request(
        &projection("", Vec::new()),
        &CallSettings {
            model: "openai/gpt-5.5".parse().unwrap(),
            reasoning_effort: None,
        },
    );

    assert_eq!(client.backend_label(), "api");
    assert_eq!(request.model, "gpt-5.5");
}

#[test]
fn shared_client_non_success_error_uses_policy_label() {
    let client = ResponsesClient::new(test_policy());
    let err = client.non_success_error(
        StatusCode::BAD_REQUEST,
        &HeaderMap::new(),
        r#"{"message":"bad payload"}"#,
    );

    assert_eq!(
        err,
        ProviderError::Api {
            message: "OpenAI Responses request failed: 400 Bad Request".to_string(),
            status_code: Some(400),
            error_code: None,
        }
    );
}

#[test]
fn parse_sse_message_reads_event_and_data_lines() {
    let message =
        parse_sse_message("event: response\ndata: {\"type\":\"response.completed\"}\n").unwrap();

    assert_eq!(message.event.as_deref(), Some("response"));
    assert_eq!(message.data, "{\"type\":\"response.completed\"}");
}

#[test]
fn parse_sse_message_ignores_event_only_frames() {
    assert!(parse_sse_message("event: ping\n\n").is_none());
}

#[test]
fn sse_decoder_handles_chunked_messages() {
    let mut decoder = SseDecoder::default();
    assert!(
        decoder
            .push(b"data: {\"type\":\"response.output_text.delta\",")
            .unwrap()
            .is_empty()
    );
    let messages = decoder.push(b"\"delta\":\"hi\"}\n\n").unwrap();

    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].data,
        "{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}"
    );
}

#[test]
fn sse_decoder_rejects_frames_larger_than_buffer_cap() {
    let mut decoder = SseDecoder::default();
    let err = decoder
        .push(&vec![b'x'; MAX_SSE_BUFFER_BYTES + 1])
        .unwrap_err();

    assert_eq!(
        err,
        ProviderError::Parse(format!(
            "OpenAI Responses SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
        ))
    );
}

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

#[test]
fn non_success_error_includes_status_and_code() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        test_policy(),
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
        }
    );
}

#[test]
fn non_success_error_omits_plain_text_body_from_user_message() {
    let headers = HeaderMap::new();
    let err = non_success_error(
        test_policy(),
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
        }
    );
}

#[test]
fn same_chunk_delta_and_failed_event_preserves_partial_output() {
    let mut decoder = SseDecoder::default();
    let events = process_sse_messages(
        &mut decoder,
        b"data: {\"type\":\"response.content_part.delta\",\"delta\":{\"text\":\"hi\"}}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"denied\",\"code\":\"nope\"}}}\n\n",
        test_policy(),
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
        test_policy(),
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
        test_policy(),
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
        test_policy(),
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
            }),
        ]
    );
}
#[test]
fn request_advertises_runtime_definitions_from_projection() {
    let definition = crate::tool::ToolDefinition {
        name: "runtime_lookup".into(),
        description: "Look up a runtime resource".into(),
        parameters: serde_json::json!({"type":"object","properties":{"key":{"type":"string"}},"required":["key"]}),
        eligibility: crate::tool::ToolEligibility::AllModes,
        scope: crate::tool::ToolScope::AllSessions,
    };
    let prompt = projection("", Vec::new()).with_tool_definitions(vec![definition.clone()]);
    let request = build_request(&prompt, &CallSettings::default(), test_policy());
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name, definition.name);
    assert_eq!(request.tools[0].parameters, definition.parameters);
}
