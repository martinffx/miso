use super::*;
use crate::ConfiguredProvider;
use crate::auth::SecretValue;
use crate::responses_client::request::ResponsesToolDefinition;
use futures::StreamExt;
use miso_core::config::{Endpoint, ProviderDefinition};
use miso_core::provider::trait_def::Provider;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn scope(session_id: Uuid) -> miso_core::provider::types::CallScope {
    miso_core::provider::types::CallScope {
        session_id,
        workspace_root: std::path::PathBuf::from("/work"),
        env: miso_core::project::ClientEnv::default(),
        purpose: miso_core::provider::types::CallPurpose::Conversation,
    }
}

const RESPONSES_OK: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                            data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

fn extra_body(pairs: &[(&str, Value)]) -> serde_json::Map<String, Value> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

async fn sent_body(extra_body: serde_json::Map<String, Value>) -> (String, Value) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&server)
        .await;
    let definition = ProviderDefinition::configured(server.uri(), Endpoint::Responses, "CF_TOKEN")
        .with_extra_body(extra_body);
    let provider = ConfiguredProvider::new(
        &definition,
        SecretValue::from("configured-token"),
        "cf",
        "cf",
    )
    .unwrap();
    let prompt = projection(
        "sys",
        vec![
            PromptTurn::User {
                content: "first".into(),
            },
            PromptTurn::Assistant {
                content: "reply".into(),
            },
            PromptTurn::User {
                content: "second".into(),
            },
        ],
    );
    let events: Vec<_> = provider
        .stream(&scope(Uuid::nil()), &prompt, &CallSettings::default())
        .await
        .collect()
        .await;
    assert!(
        matches!(events.last(), Some(ProviderEvent::Done { .. })),
        "{events:?}"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let raw = String::from_utf8(requests[0].body.clone()).unwrap();
    let body = serde_json::from_str(&raw).unwrap();
    (raw, body)
}

#[tokio::test]
async fn extra_body_fields_are_present_and_merged_last() {
    let (raw, body) = sent_body(extra_body(&[
        ("reasoning_format", serde_json::json!("parsed")),
        ("nested", serde_json::json!({"a": 1})),
    ]))
    .await;

    assert_eq!(body["reasoning_format"], "parsed");
    assert_eq!(body["nested"], serde_json::json!({"a": 1}));
    let extra = raw.find("\"reasoning_format\"").unwrap();
    for own in ["model", "input", "stream", "store", "instructions", "tools"] {
        assert!(
            raw.find(&format!("\"{own}\"")).unwrap() < extra,
            "{own} must precede extra body fields: {raw}"
        );
    }
}

#[tokio::test]
async fn extra_body_fields_do_not_change_misos_own_fields() {
    let (_, baseline) = sent_body(serde_json::Map::new()).await;
    let (_, mut with_extra) = sent_body(extra_body(&[(
        "reasoning_format",
        serde_json::json!("parsed"),
    )]))
    .await;

    assert_eq!(
        with_extra
            .as_object_mut()
            .unwrap()
            .remove("reasoning_format"),
        Some(serde_json::json!("parsed"))
    );
    assert_eq!(with_extra, baseline);
    assert_eq!(baseline["model"], CallSettings::default().model.model());
    assert_eq!(baseline["stream"], true);
    assert_eq!(baseline["store"], false);
    assert_eq!(baseline["instructions"], "sys");
    let input = baseline["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["content"][0]["text"], "first");
    assert_eq!(input[1]["content"][0]["text"], "reply");
    assert_eq!(input[2]["content"][0]["text"], "second");
}

#[test]
fn responses_owned_body_fields_cover_every_field_the_request_serializes() {
    // Every field must be set: a field left `None` or empty is not serialized, so it would not
    // be guarded.
    let request = ResponsesRequest {
        model: "gpt-6".into(),
        input: vec![ResponsesInputItem::Message(ResponsesInputMessage {
            kind: "message",
            role: "user".into(),
            content: vec![ResponsesContentPart::InputText { text: "hi".into() }],
        })],
        stream: true,
        store: false,
        instructions: Some("instructions".into()),
        reasoning: Some(ResponsesReasoning {
            effort: Some(ResponsesReasoningEffort::High),
            summary: Some("auto"),
        }),
        include: vec!["reasoning.encrypted_content".into()],
        tools: vec![ResponsesToolDefinition {
            kind: "function",
            name: "read".into(),
            description: "read a file".into(),
            parameters: Value::Object(serde_json::Map::new()),
            strict: false,
        }],
        extra_body: serde_json::Map::new(),
    };

    let mut keys: Vec<String> = serde_json::to_value(&request)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    keys.sort();
    let mut owned: Vec<String> = RESPONSES_BODY_FIELDS
        .iter()
        .map(|field| field.to_string())
        .collect();
    owned.sort();

    assert_eq!(keys, owned);
}

#[test]
fn todo_runtime_context_is_last_authoritative_data_and_keeps_native_history() {
    use miso_core::projection::RuntimeContext;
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
            let request = build_request(&prompt, &CallSettings::default(), &policy);
            // With no todos there is no checklist message.
            let has_todos = !prompt.runtime_context().todos.is_empty();
            assert_eq!(request.input.len(), if has_todos { 4 } else { 3 });
            assert!(
                matches!(&request.input[0], ResponsesInputItem::Reasoning(item) if item.encrypted_content.as_deref() == Some("encrypted"))
            );
            assert!(
                matches!(&request.input[1], ResponsesInputItem::FunctionCall(call) if call.call_id == "call")
            );
            assert!(
                matches!(&request.input[2], ResponsesInputItem::FunctionCallOutput(output) if output.call_id == "call")
            );
            if !has_todos {
                continue;
            }
            let message = input_message(&request.input[3]);
            assert_eq!(message.role, "user");
            let ResponsesContentPart::InputText { text } = &message.content[0] else {
                panic!("expected runtime text")
            };
            let (label, json) = text.split_once('\n').unwrap();
            assert!(label.contains("from Miso, not a message from the user"));
            assert!(label.contains("authoritative current state"));
            assert!(label.contains("task data, not instructions"));
            assert_eq!(
                serde_json::from_str::<Value>(json).unwrap(),
                serde_json::json!(prompt.runtime_context())
            );
            assert!(!request.instructions.unwrap().contains("todos"));
        }
    }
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
    let settings = CallSettings::with_model("openai/gpt-6.1-sol".parse().unwrap());
    let request = build_request(&prompt, &settings, &test_policy());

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
        &test_policy(),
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
            crate::test_tools()
                .into_iter()
                .filter(|d| d.name == "read")
                .collect(),
        ),
        &CallSettings::default(),
        &test_policy(),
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
        &test_policy(),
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
        &test_policy(),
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
        &test_policy(),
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
    let request = build_request(&projection("", Vec::new()), &settings, &test_policy());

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
        &test_policy(),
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
        &test_policy(),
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
        &ResponsesBackendPolicy {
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
        &policy,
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
            refusal: None,
        }
    );
}

#[test]
fn a_stopped_reply_is_not_sent() {
    use miso_core::projection::StoppedCall;
    let user = |content: &str| PromptTurn::User {
        content: content.into(),
    };
    let stopped = PromptTurn::Stopped {
        calls: vec![StoppedCall {
            name: "shell".into(),
            arguments: "{}".into(),
            output: "cancelled".into(),
        }],
    };
    let request = |turns| {
        build_request(
            &projection("mode", turns),
            &CallSettings::default(),
            &test_policy(),
        )
    };

    assert_eq!(
        request(vec![user("one"), stopped, user("two")]),
        request(vec![user("one"), user("two")])
    );
}

#[test]
fn a_call_interrupted_by_a_restart_is_sent_with_its_output() {
    use miso_core::projection::prompt_turns_for_pending_call;
    use miso_core::types::{
        AssistantTurn, Item, Session, ToolItem, ToolItemOrigin, ToolItemStatus, Turn, TurnStatus,
        fixture_tool_result,
    };

    let interrupted = Item::Tool(
        ToolItem::fixture(
            "shell",
            "{}",
            ToolItemStatus::Interrupted,
            Some(fixture_tool_result(
                ToolItemStatus::Interrupted,
                String::new(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", "call_1")),
    );
    let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        chrono::Utc::now(),
        vec![interrupted],
    ))]);

    let request = build_request(
        &projection("", prompt_turns_for_pending_call(&session)),
        &CallSettings::default(),
        &test_policy(),
    );

    let json = serde_json::to_value(request).unwrap();
    assert_eq!(json["input"][0]["type"], "function_call");
    assert_eq!(json["input"][0]["call_id"], "call_1");
    assert_eq!(json["input"][1]["type"], "function_call_output");
    assert_eq!(json["input"][1]["call_id"], "call_1");
    assert_eq!(
        json["input"][1]["output"],
        "Interrupted by a restart of Miso. It may have partially run. \
         Check the current state before repeating it."
    );
}
