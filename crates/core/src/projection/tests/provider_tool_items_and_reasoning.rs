use super::*;
use crate::types::apply_settings;

#[test]
fn provider_tool_items_project_native_call_and_output_in_item_order() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![
            response_item("before"),
            Item::Tool(
                ToolItem::fixture(
                    "read",
                    "{\"path\":\"src/lib.rs\"}",
                    ToolItemStatus::Completed,
                    Some(crate::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "Read lines 1-1 from src/lib.rs.".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_1".to_string(),
                    "call_1".to_string(),
                )),
            ),
            response_item("after"),
            Item::Tool(
                ToolItem::fixture(
                    "write",
                    "{\"path\":\"src/lib.rs\",\"content\":\"x\"}",
                    ToolItemStatus::Failed,
                    Some(crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::failure("io", "failed")),
                        true,
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_2".to_string(),
                    "call_2".to_string(),
                )),
            ),
        ],
    )]);

    assert_eq!(
        prompt_turns_for_pending_call(&session),
        vec![
            PromptTurn::Assistant {
                content: "before".to_string()
            },
            PromptTurn::ToolCall {
                call_id: "call_1".to_string(),
                name: "read".to_string(),
                arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_1".to_string(),
                output: "Read lines 1-1 from src/lib.rs.".to_string(),
            },
            PromptTurn::Assistant {
                content: "after".to_string()
            },
            PromptTurn::ToolCall {
                call_id: "call_2".to_string(),
                name: "write".to_string(),
                arguments: "{\"path\":\"src/lib.rs\",\"content\":\"x\"}".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_2".to_string(),
                output: "Error [io]: failed".to_string(),
            },
        ]
    );
}

fn tagged_reasoning_item(summary: &str, provider: Option<ProviderId>) -> Item {
    let item = ReasoningItem::new(summary, ReasoningItemStatus::Completed)
        .with_encrypted_content(Some("encrypted"));
    Item::Reasoning(match provider {
        Some(provider) => item.with_provider(provider),
        None => item,
    })
}

#[test]
fn reasoning_replays_only_to_the_provider_that_produced_it() {
    let mut session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![
            tagged_reasoning_item(
                "openai",
                Some(crate::config::ProviderId::new("openai").unwrap()),
            ),
            tagged_reasoning_item(
                "openrouter",
                Some(crate::config::ProviderId::new("openrouter").unwrap()),
            ),
            tagged_reasoning_item("untagged", None),
        ],
    )]);
    let summaries = |session: &Session| -> Vec<String> {
        prompt_turns_for_pending_call(session)
            .into_iter()
            .filter_map(|turn| match turn {
                PromptTurn::Reasoning { summaries, .. } => Some(summaries.concat()),
                _ => None,
            })
            .collect()
    };

    apply_settings(&mut session, crate::types::CallSettings::on_openai());
    assert_eq!(summaries(&session), ["openai", "untagged"]);

    apply_settings(
        &mut session,
        crate::types::CallSettings::with_model("openrouter/moonshotai/kimi-k3".parse().unwrap()),
    );
    assert_eq!(summaries(&session), ["openrouter", "untagged"]);
}

/// A `shell` call that a stop of Miso settled Interrupted.
fn interrupted_call() -> Item {
    Item::Tool(
        ToolItem::fixture(
            "shell",
            "{\"command\":\"make\"}",
            ToolItemStatus::Interrupted,
            Some(crate::types::fixture_tool_result(
                ToolItemStatus::Interrupted,
                "partial".to_string(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", "call_1")),
    )
}

#[test]
fn a_call_interrupted_in_a_continuing_turn_says_it_may_have_partially_run() {
    for status in [TurnStatus::AwaitingToolResponse, TurnStatus::Finalized] {
        let session = Session::with_turns_for_test(vec![assistant_turn(
            status,
            vec![response_item("a"), interrupted_call(), response_item("b")],
        )]);

        assert_eq!(
            prompt_turns_for_pending_call(&session),
            vec![
                PromptTurn::Assistant {
                    content: "a".to_string()
                },
                PromptTurn::ToolCall {
                    call_id: "call_1".to_string(),
                    name: "shell".to_string(),
                    arguments: "{\"command\":\"make\"}".to_string(),
                },
                PromptTurn::ToolOutput {
                    call_id: "call_1".to_string(),
                    output: "Interrupted by a restart of Miso. It may have partially run. \
                             Check the current state before repeating it."
                        .to_string(),
                },
                PromptTurn::Assistant {
                    content: "b".to_string()
                },
            ],
            "{status:?}"
        );
    }
}

#[test]
fn a_call_interrupted_in_a_turn_the_user_stopped_stays_in_the_stopped_reply() {
    let session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Interrupted,
        vec![interrupted_call()],
    )]);

    let turns = prompt_turns_for_pending_call(&session);

    assert!(
        matches!(
            turns.as_slice(),
            [PromptTurn::Stopped { calls }]
                if calls.len() == 1 && !calls[0].output.contains("restart")
        ),
        "{turns:?}"
    );
}
