use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::{apply_certain_decider, apply_start_assistant_turn};

#[test]
fn skill_projection_references_unchanged_bodies_across_origins_with_current_arguments() {
    let turns = vec![
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "first", false),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "second", true),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY B", "third", false),
        skill_snapshot("review", "/deleted/review", "UNIQUE BODY A", "fourth", true),
        skill_snapshot("review", "/other/review", "UNIQUE BODY A", "fifth", false),
        skill_snapshot("other", "/deleted/review", "UNIQUE BODY A", "sixth", true),
    ];
    let session = Session::with_turns_for_test(turns);
    let original = serde_json::to_string(&session).unwrap();
    let projection = prompt_turns_for_pending_call(&session);
    let outputs: Vec<_> = projection
        .iter()
        .filter_map(|p| match p {
            PromptTurn::ToolOutput { output, .. } => Some(output),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 6);
    assert!(outputs[0].contains("UNIQUE BODY A"));
    assert!(!outputs[1].contains("UNIQUE BODY A"));
    assert!(outputs[1].contains("previously loaded"));
    assert!(outputs[1].contains("second"));
    assert!(outputs[2].contains("UNIQUE BODY B"));
    assert!(
        outputs[3..]
            .iter()
            .all(|output| output.contains("UNIQUE BODY A"))
    );
    assert_eq!(
        projection
            .iter()
            .filter(|p| matches!(p, PromptTurn::ToolCall { .. }))
            .count(),
        6
    );
    assert_eq!(serde_json::to_string(&session).unwrap(), original);
    // A projection with no predecessor must include its first body in full.
    assert!(projected_outputs(vec![(*session.turns()[1]).clone()])[0].contains("UNIQUE BODY A"));
    // No serde replay here: this fixture deliberately places user-context
    // tool items in assistant turns to exercise cross-origin dedup, which is
    // not a legal stored Session and is rejected at `Session`'s parse boundary.
}

#[test]
fn unprojected_skill_predecessors_do_not_suppress_body() {
    for status in [
        UserTurnStatus::Pending,
        UserTurnStatus::Ready,
        UserTurnStatus::Materializing,
    ] {
        let mut first = skill_snapshot("review", "/review", "body", "", false);
        let Turn::User(user) = &mut first else {
            unreachable!()
        };
        user.set_status_for_test(status);
        let outputs = projected_outputs(vec![
            first,
            skill_snapshot("review", "/review", "body", "", true),
        ]);
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].starts_with("body"));
    }
}

#[test]
fn todo_runtime_context_uses_current_state_even_when_history_differs() {
    use crate::agent::todo::TodoUpdate;
    use crate::miso_core::tool::{ToolOutput, ToolResult};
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
                crate::miso_core::tool::GateRequest::new(serde_json::json!({"todos": []})),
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
fn child_results_are_attributed_input_only_after_selection() {
    use crate::agent::types::{
        DelegatedResultTurn, ResultAttribution, ResultDeliveryState, RunOutcome,
    };
    let full_answer =
        "First finding\nSecond finding\nThird finding\nFourth finding\nFinal recommendation";
    let result = Turn::DelegatedResult(DelegatedResultTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        ResultAttribution {
            child_session_id: Uuid::new_v4(),
            definition: "general".into(),
            color: Some(crate::agent::types::AgentColor::Purple),
            label: "Inspector".into(),
            assignment_number: 2,
            outcome: RunOutcome::Failed {
                error: "lost connection".into(),
                incomplete_response: full_answer.into(),
            },
            delivery: ResultDeliveryState::Pending,
        },
    ));
    let mut session = Session::with_turns_for_test(vec![result]);
    assert!(prompt_turns_for_pending_call(&session).is_empty());
    apply_certain_decider(&mut session, |s| s.select_child_results(true));
    let projected = prompt_turns_for_pending_call(&session);
    assert!(
        matches!(&projected[..], [PromptTurn::User { content }] if content.contains("Inspector") && content.contains("assignment 2") && content.contains("lost connection") && content.contains(&serde_json::to_string(full_answer).unwrap()) && content.contains("Failed"))
    );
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
    use crate::miso_core::tool::{ToolOutput, ToolResult};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "retired_runtime_tool", "{}")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            id,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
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

/// Prompt caching needs the same bytes on every call, so a replayed output keeps the key order
/// it was first sent with.
#[test]
fn a_replayed_session_projects_the_same_tool_output_bytes() {
    let turn = skill_snapshot("review", "/review", "body", "focus", false);
    let session = Session::with_turns_for_test(vec![turn]);
    let replayed = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(
        prompt_turns_for_pending_call(&replayed),
        prompt_turns_for_pending_call(&session)
    );
}
