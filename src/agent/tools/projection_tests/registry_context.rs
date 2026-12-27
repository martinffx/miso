use super::*;
use crate::tool::ToolRegistry;

#[test]
fn todo_runtime_context_uses_current_state_even_when_history_differs() {
    use crate::agent::todo::TodoUpdate;
    use miso_core::tool::{ToolOutput, ToolResult};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let snapshots = [
        serde_json::json!({"todos": [{"content": "settled last", "status": "in_progress"}]}),
        serde_json::json!({"todos": [{"content": "settled first", "status": "done"}]}),
    ];
    for (index, snapshot) in snapshots.iter().enumerate() {
        let id = apply_decider(&mut session, |s| {
            s.append_provider_tool_call(
                format!("p{index}"),
                format!("c{index}"),
                "todo",
                snapshot.to_string(),
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| {
            s.prepare_provider_tool(
                id,
                miso_core::tool::GateRequest::new(serde_json::json!({"todos": []})),
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
        apply_decider(&mut session, |s| {
            s.settle_provider_tool(
                id,
                ToolResult::from_execution(
                    Ok(ToolOutput {
                        data: Some(Box::new(snapshot.clone())),
                        ..Default::default()
                    }),
                    true,
                ),
            )
        })
        .unwrap();
    }
    apply_decider(&mut session, |s| {
        s.replace_todos(TodoUpdate::decode(snapshots[0].clone()).unwrap().todos)
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    let mode = PromptMode::new("code", "Code", "stable instructions").unwrap();
    for cleared in [false, true] {
        if cleared {
            session.todos_mut_for_test().clear();
        }
        // Projection also works on a deserialized Session without replaying its history.
        let restored =
            Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
        let before = restored.clone();
        let prompt = prompt_projection_for_pending_call_with_instructions(
            &mode,
            &InstructionSet::default(),
            &restored,
            &test_registry(),
        );
        assert_eq!(
            prompt.runtime_context().todos,
            restored.todos().iter().cloned().collect::<Vec<_>>()
        );
        assert_eq!(prompt.system_context().rendered(), "stable instructions\n");
        assert_eq!(
            prompt
                .turns()
                .iter()
                .filter(|turn| matches!(
                    turn,
                    PromptTurn::ToolCall { .. } | PromptTurn::ToolOutput { .. }
                ))
                .count(),
            4
        );
        assert_eq!(restored, before);
    }
}

#[test]
fn oversized_child_response_is_truncated_and_points_to_the_child_session() {
    use crate::agent::types::{
        DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome,
    };
    let huge_answer = "a".repeat(50);
    let child_session_id = Uuid::new_v4();
    let result = Turn::DelegatedResult(DelegatedResultTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        ResultAttribution {
            child_session_id,
            definition: "general".into(),
            color: None,
            label: "Inspector".into(),
            assignment_number: 0,
            outcome: RunOutcome::Completed {
                response: huge_answer.clone(),
            },
            delivery: ResultDeliveryState::Submitting,
        },
    ));
    let session = Session::with_turns_for_test(vec![result]);
    let limits = crate::config::ToolLimits {
        projection_tool_output_chars: NonZeroUsize::new(10).unwrap(),
        ..Default::default()
    };
    let mode = PromptMode::new("review", "Review", "review prompt").unwrap();
    let projection = prompt_projection_with_limits(
        &mode,
        &InstructionSet::default(),
        &session,
        test_registry()
            .eligible_definitions(mode.id())
            .cloned()
            .collect(),
        &limits,
    );
    let projected = projection.turns();
    let [PromptTurn::User { content }] = projected else {
        unreachable!("expected exactly one projected turn")
    };
    assert!(!content.contains(&huge_answer));
    assert!(content.contains("[truncated, 40 chars omitted]"));
    assert!(content.contains(&format!(
        "Full transcript in child Session {child_session_id}"
    )));
}

#[test]
fn stored_results_project_without_registration_and_exclude_presentation_metadata() {
    use crate::tool::{ToolOutput, ToolResult};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "retired_runtime_tool", "{}")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(id, crate::tool::GateRequest::new(serde_json::json!({})))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            id,
            ToolResult::from_execution(
                Ok(ToolOutput {
                    text: "stored text".into(),
                    data: Some(Box::new(serde_json::json!({"answer":42}))),
                    ui: Some(Box::new(serde_json::json!({"label":"presentation only"}))),
                    source_sha256: None,
                }),
                true,
            ),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    let stored = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let projection = prompt_projection_for_pending_call_with_instructions(
        &PromptMode::new("code", "Code", "instructions").unwrap(),
        &InstructionSet::default(),
        &stored,
        &ToolRegistry::default(),
    );
    assert!(projection.tool_definitions().is_empty());
    assert_eq!(
        projection.turns(),
        &[
            PromptTurn::ToolCall {
                call_id: "c".into(),
                name: "retired_runtime_tool".into(),
                arguments: "{}".into()
            },
            PromptTurn::ToolOutput {
                call_id: "c".into(),
                output: "stored text\n{\"answer\":42}".into()
            },
        ]
    );
}
