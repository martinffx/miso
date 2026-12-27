use super::*;
use miso_core::types::apply_decider;

#[test]
fn prompt_projection_contains_rendered_system_context() {
    let mode = PromptMode::new("review", "Review", "review prompt\r\n\r\n").unwrap();
    let session = Session::default();

    let instructions = InstructionSet::default();
    let projection = prompt_projection_for_pending_call_with_instructions(
        &mode,
        &instructions,
        &session,
        &test_registry(),
    );

    assert_eq!(projection.system_context().rendered(), "review prompt\n");
}

#[test]
fn prompt_projection_leaves_write_and_edit_out_of_plan_mode_and_keeps_custom_modes_full_access() {
    let session = Session::default();
    let instructions = InstructionSet::default();
    let plan = PromptMode::new("plan", "Plan", "plan").unwrap();
    let custom = PromptMode::new("review", "Review", "review").unwrap();

    assert_eq!(
        prompt_projection_for_pending_call_with_instructions(
            &plan,
            &instructions,
            &session,
            &test_registry()
        )
        .tool_names(),
        ["read", "shell", "todo"]
    );
    assert_eq!(
        prompt_projection_for_pending_call_with_instructions(
            &custom,
            &instructions,
            &session,
            &test_registry()
        )
        .tool_names(),
        ["read", "write", "edit", "shell", "todo"]
    );
}

#[test]
fn prompt_projection_composes_instruction_files_into_system_context() {
    let mode = PromptMode::new("review", "Review", "review prompt").unwrap();
    let instructions = InstructionSet::new(vec![miso_core::instructions::InstructionFile::new(
        miso_core::instructions::InstructionScope::Global,
        "AGENTS.md",
        "global instruction",
    )]);
    let session = Session::default();

    let projection = prompt_projection_for_pending_call_with_instructions(
        &mode,
        &instructions,
        &session,
        &test_registry(),
    );

    assert_eq!(
        projection.system_context().rendered(),
        concat!(
            "review prompt\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n"
        )
    );
}

#[test]
fn prompt_projection_keeps_session_turns_dynamic_and_ordered() {
    let session = Session::with_turns_for_test(vec![
        user_turn("processed", UserTurnStatus::Done),
        assistant_turn(TurnStatus::Finalized, vec![response_item("reply")]),
        user_turn("selected", UserTurnStatus::Submitting),
        user_turn("future", UserTurnStatus::Pending),
    ]);
    let mode = PromptMode::new("review", "Review", "review prompt").unwrap();

    let instructions = InstructionSet::default();
    let projection = prompt_projection_for_pending_call_with_instructions(
        &mode,
        &instructions,
        &session,
        &test_registry(),
    );

    assert_eq!(
        projection.turns(),
        &[
            PromptTurn::User {
                content: "processed".to_string(),
            },
            PromptTurn::Assistant {
                content: "reply".to_string(),
            },
            PromptTurn::User {
                content: "selected".to_string(),
            },
        ]
    );
}

#[test]
fn prompt_projection_preserves_turn_exclusion_rules() {
    let session = Session::with_turns_for_test(vec![
        Turn::Summary(SummaryTurn::for_test(timestamp(), "summary")),
        assistant_turn(TurnStatus::Streaming, vec![response_item("live")]),
        assistant_turn(
            TurnStatus::Finalized,
            vec![
                reasoning_item("thinking", Some("encrypted")),
                Item::Tool(
                    ToolItem::fixture(
                        "bash",
                        "pwd",
                        ToolItemStatus::Completed,
                        Some(miso_core::types::fixture_tool_result(
                            ToolItemStatus::Completed,
                            "/tmp".to_string(),
                        )),
                    )
                    .with_origin(ToolItemOrigin::provider("fc_1", "call_1")),
                ),
            ],
        ),
    ]);
    let mode = PromptMode::new("review", "Review", "review prompt").unwrap();

    let instructions = InstructionSet::default();
    let projection = prompt_projection_for_pending_call_with_instructions(
        &mode,
        &instructions,
        &session,
        &test_registry(),
    );

    assert_eq!(
        projection.turns(),
        &[
            PromptTurn::Reasoning {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["thinking".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            },
            PromptTurn::ToolCall {
                call_id: "call_1".to_string(),
                name: "bash".to_string(),
                arguments: "pwd".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: "call_1".to_string(),
                output: "/tmp".to_string(),
            },
        ]
    );
}

#[test]
fn projection_preserves_skills_limits_and_current_todos_together() {
    let skill = skill_snapshot(
        "review",
        "/deleted/review",
        "Stored instructions",
        "args",
        true,
    );
    // The staged skill history is not a valid Session, so the checklist is decided before it.
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.replace_todos(
            serde_json::from_value(serde_json::json!([
                {"content": "Current task", "status": "in_progress"}
            ]))
            .unwrap(),
        )
    })
    .unwrap();
    session.turns_mut_for_test().push(skill);
    let before = session.clone();
    let limits = ToolLimits {
        projection_tool_output_chars: NonZeroUsize::new(3).unwrap(),
        ..Default::default()
    };
    let projection = prompt_projection_with_limits(
        &PromptMode::new("code", "Code", "instructions").unwrap(),
        &InstructionSet::default(),
        &session,
        test_registry()
            .eligible_definitions("code")
            .cloned()
            .collect(),
        &limits,
    );
    assert_eq!(
        projection.runtime_context().todos,
        session.todos().iter().cloned().collect::<Vec<_>>()
    );
    assert!(projection.turns().iter().any(|turn| matches!(
        turn, PromptTurn::ToolOutput { output, .. }
            if output.contains("Stored instructions") && output.contains("args")
    )));
    assert_eq!(session, before);
}
