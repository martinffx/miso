use super::*;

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
            let request = build_request(&prompt, &CallSettings::default(), &policy);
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
            crate::agent::projection::test_registry()
                .definitions()
                .filter(|d| d.name == "read")
                .cloned()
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
        &test_policy(),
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
        }
    );
}

#[test]
fn a_stopped_reply_is_not_sent() {
    use crate::agent::projection::StoppedCall;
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
