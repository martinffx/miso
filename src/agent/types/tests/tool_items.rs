use super::*;
use crate::agent::types::apply_decider;

#[test]
fn complete_tool_item_updates_matching_output_and_status() {
    let (tool_id, mut tool) = tool_item(ToolItemStatus::Pending, None);
    let Item::Tool(prepared) = &mut tool else {
        unreachable!()
    };
    prepared.lifecycle =
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(serde_json::json!({}))).into();
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
        ..Session::default()
    };

    apply_decider(&mut session, |s| {
        s.complete_tool_item(tool_id, UserMessage::new("approved"))
    })
    .unwrap();

    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(
        session
            .provider_tool_item(tool_id)
            .and_then(|tool| tool.output()),
        Some("approved")
    );
}

#[test]
fn provider_tool_items_retain_correlation_and_lifecycle() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();

    let tool_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
    })
    .unwrap();

    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            tool_id,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(tool_id)).unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            tool_id,
            crate::miso_core::tool::ToolResult::from_execution(Ok("Read lines 1-1.".into()), true),
        )
    })
    .unwrap();

    let tool = session.provider_tool_item(tool_id).unwrap();
    assert_eq!(tool.provider_item_id(), Some("fc_1"));
    assert_eq!(tool.call_id(), "call_1");
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert_eq!(tool.output(), Some("Read lines 1-1."));
}

#[test]
fn successful_result_cannot_bypass_approval() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();

    let input = session
        .provider_tool_item(tool_id)
        .unwrap()
        .input()
        .to_string();

    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            tool_id,
            crate::miso_core::tool::GateRequest {
                arguments: serde_json::from_str(&input).unwrap(),
                approval: Some(crate::miso_core::tool::ApprovalRequest {
                    subject: crate::miso_core::tool::ApprovalSubject::Other,
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
    })
    .unwrap();
    let result = apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            tool_id,
            crate::miso_core::tool::ToolResult::from_execution(
                Ok("unauthorized output".into()),
                true,
            ),
        )
    });

    assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert_eq!(
        session.provider_tool_item(tool_id).expect("tool").output(),
        None
    );
}

#[test]
fn a_denial_is_refused_once_the_call_is_approved() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let gated = |session: &mut Session, call: &str| {
        let id = apply_decider(session, |s| {
            s.append_provider_tool_call(call, call, "shell", r#"{"command":"pwd"}"#)
        })
        .unwrap();
        apply_decider(session, |s| {
            s.prepare_provider_tool(
                id,
                crate::miso_core::tool::GateRequest {
                    arguments: serde_json::json!({"command":"pwd"}),
                    approval: Some(crate::miso_core::tool::ApprovalRequest {
                        subject: crate::miso_core::tool::ApprovalSubject::Other,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
        })
        .unwrap();
        apply_decider(session, |s| s.approve_provider_tool(id, Approver::Auto)).unwrap();
        id
    };
    let denied = || crate::miso_core::tool::ToolResult::Denied {
        message: "no".into(),
    };

    // A permission rule approved it first: a later denial is stale and changes nothing.
    let approved = gated(&mut session, "fc_a");
    assert_eq!(
        apply_decider(&mut session, |s| s.settle_provider_tool(approved, denied())),
        Err(ToolItemUpdateError::InvalidToolStatus)
    );
    assert_eq!(
        session.tool_item_status(approved),
        Some(ToolItemStatus::Approved)
    );

    // Once running, a denial is too late.
    let running = gated(&mut session, "fc_b");
    apply_decider(&mut session, |s| s.start_provider_tool_item(running)).unwrap();
    assert_eq!(
        apply_decider(&mut session, |s| s.settle_provider_tool(running, denied())),
        Err(ToolItemUpdateError::InvalidToolStatus)
    );
}

#[test]
fn provider_tool_items_can_be_found_and_updated_by_provider_item_id() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "")
    })
    .unwrap();

    apply_decider(&mut session, |s| {
        s.set_provider_tool_item_input_by_provider_item_id("fc_1", "{\"path\":\"src/lib.rs\"}")
    })
    .unwrap();

    let tool = session
        .provider_tool_item_by_provider_item_id("fc_1")
        .unwrap();
    assert_eq!(tool.id, tool_id);
    assert_eq!(tool.input, "{\"path\":\"src/lib.rs\"}");
}

#[test]
fn provider_tool_call_reusing_a_session_call_id_is_refused() {
    let mut session = Session::default();
    let user = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(user)).unwrap();
    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(
            user,
            vec![user_read_tool_item("call_miso_read_0123456789abcdef")],
        )
    })
    .unwrap();
    apply_start_assistant_turn(&mut session).unwrap();
    let first = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            first,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(first)).unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            first,
            crate::miso_core::tool::ToolResult::from_execution(Ok("done".into()), true),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    apply_start_assistant_turn(&mut session).unwrap();
    for reused in ["call_1", "call_miso_read_0123456789abcdef"] {
        assert!(matches!(
            apply_decider(&mut session, |s| s
                .append_provider_tool_call("fc_2", reused, "read", "")),
            Err(AssistantTurnUpdateError::InvalidToolCall)
        ));
    }
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_2", "call_2", "read", "")
    })
    .unwrap();
    session.assert_round_trips_for_test();
}

#[test]
fn provider_tool_item_lookup_uses_the_open_assistant_turn() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let first = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "first")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            first,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(first)).unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            first,
            crate::miso_core::tool::ToolResult::from_execution(Ok("done".into()), true),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    apply_start_assistant_turn(&mut session).unwrap();
    let second = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_2", "read", "second")
    })
    .unwrap();

    assert_eq!(
        session
            .provider_tool_item_by_provider_item_id("fc_1")
            .map(|tool| tool.id),
        Some(second)
    );
}

#[test]
fn append_provider_tool_call_rejects_non_streaming_turns() {
    let mut session = Session::default();

    let result = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "approval", "Need approval?")
    });

    assert_eq!(
        result,
        Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
    );
}

#[test]
fn finalize_assistant_turn_rejects_awaiting_tool_response_turns() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![],
        )]),
        ..Session::default()
    };

    let result = apply_decider(&mut session, |s| s.finalize_assistant_turn());

    assert_eq!(
        result,
        Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
    );
}

#[test]
fn complete_tool_item_rejects_unknown_tool_item() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![response_item("assistant")],
        )]),
        ..Session::default()
    };

    let result = apply_decider(&mut session, |s| {
        s.complete_tool_item(Uuid::new_v4(), UserMessage::new("approved"))
    });

    assert_eq!(result, Err(ToolItemUpdateError::UnknownToolItem));
}

#[test]
fn complete_tool_item_rejects_terminal_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Completed, Some("approved"));
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
        ..Session::default()
    };

    let result = apply_decider(&mut session, |s| {
        s.complete_tool_item(tool_id, UserMessage::new("second answer"))
    });

    assert_eq!(result, Err(ToolItemUpdateError::TerminalToolItem));
}

#[test]
fn complete_tool_item_rejects_running_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Running, None);
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
        ..Session::default()
    };

    let result = apply_decider(&mut session, |s| {
        s.complete_tool_item(tool_id, UserMessage::new("approved"))
    });

    assert_eq!(result, Err(ToolItemUpdateError::RunningToolItem));
}

#[test]
fn cancel_running_tool_items_marks_running_tools_cancelled() {
    let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
    let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![running_tool, pending_tool],
        )]),
        ..Session::default()
    };

    assert!(apply_certain_decider(&mut session, |s| s.cancel_running_tool_items()));

    assert_eq!(
        session.tool_item_status(running_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        session.tool_item_status(pending_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert!(!session.has_running_tool_item());
}

#[test]
fn recover_open_tool_response_turns_interrupts_and_cancels_open_tools_only() {
    let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
    let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
    let (completed_id, completed_tool) = tool_item(ToolItemStatus::Completed, Some("done"));
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![pending_tool, running_tool, completed_tool],
        )]),
        ..Session::default()
    };

    assert!(apply_certain_decider(&mut session, |s| {
        s.recover_open_tool_response_turns()
    }));

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert!(assistant.ended_at().is_some());
    assert_eq!(
        session.tool_item_status(pending_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        session.tool_item_status(running_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        session.tool_item_status(completed_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(
        session
            .provider_tool_item(completed_id)
            .and_then(|tool| tool.output()),
        Some("done")
    );
}

#[test]
fn recovering_a_yolo_session_interrupts_its_open_shell_calls_instead_of_running_them() {
    let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
    let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![pending_tool, running_tool],
        )]),
        ..Session::default()
    };
    apply_decider(&mut session, |s| s.set_yolo(true)).unwrap();

    assert!(apply_certain_decider(&mut session, |s| {
        s.recover_open_tool_response_turns()
    }));

    assert!(session.yolo(), "recovery keeps the Session in yolo");
    assert_eq!(
        session.tool_item_status(pending_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        session.tool_item_status(running_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert!(!session.has_running_tool_item());
}
