use super::*;

#[test]
fn tool_items_serialize_provider_call_ids_and_shell_lifecycle_states() {
    let item = ToolItem::fixture("shell", "pwd", ToolItemStatus::AwaitingApproval, None)
        .with_id(Uuid::nil())
        .with_origin(ToolItemOrigin::user_context("call_123"));

    let json = serde_json::to_string(&item).unwrap();
    let round_trip: ToolItem = serde_json::from_str(&json).unwrap();

    assert!(json.contains("call_123"));
    assert_eq!(round_trip, item);
}

#[test]
fn approving_a_shell_call_creates_a_durable_approved_state() {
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

    apply_decider(&mut session, |s| {
        s.approve_provider_tool(tool_id, Approver::Auto)
    })
    .unwrap();

    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::Approved)
    );
}

#[test]
fn cancellation_settles_each_open_state_through_the_common_result() {
    for source_status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ] {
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
        if source_status != ToolItemStatus::AwaitingApproval {
            apply_decider(&mut session, |s| {
                s.approve_provider_tool(tool_id, Approver::Auto)
            })
            .unwrap();
        }
        if source_status == ToolItemStatus::Running {
            apply_decider(&mut session, |s| s.start_provider_tool_item(tool_id)).unwrap();
        }

        let running = source_status == ToolItemStatus::Running;
        apply_decider(&mut session, |s| {
            s.settle_provider_tool(
                tool_id,
                crate::miso_core::tool::ToolResult::from_execution(
                    Err(crate::miso_core::tool::ToolError::cancelled()),
                    running,
                ),
            )
        })
        .unwrap();
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(if running {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            })
        );
        assert_eq!(
            session
                .provider_tool_item(tool_id)
                .unwrap()
                .result()
                .unwrap()
                .status(),
            if running {
                crate::miso_core::tool::ToolStatus::Interrupted
            } else {
                crate::miso_core::tool::ToolStatus::Cancelled
            }
        );
    }
}

#[test]
fn interrupting_shell_items_settles_each_open_shell_state() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let awaiting_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "fc_awaiting",
            "call_awaiting",
            "shell",
            r#"{"command":"pwd"}"#,
        )
    })
    .unwrap();
    let approved_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "fc_approved",
            "call_approved",
            "shell",
            r#"{"command":"pwd"}"#,
        )
    })
    .unwrap();
    let running_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "fc_running",
            "call_running",
            "shell",
            r#"{"command":"pwd"}"#,
        )
    })
    .unwrap();
    for tool_id in [awaiting_id, approved_id, running_id] {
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
    }
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(approved_id, Approver::Auto)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(running_id, Approver::Auto)
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(running_id)).unwrap();

    assert!(apply_certain_decider(&mut session, |s| s.cancel_running_tool_items()));

    for (tool_id, expected) in [
        (awaiting_id, ToolItemStatus::Cancelled),
        (approved_id, ToolItemStatus::Cancelled),
        (running_id, ToolItemStatus::Interrupted),
    ] {
        assert_eq!(session.tool_item_status(tool_id), Some(expected));
        assert!(
            session
                .provider_tool_item(tool_id)
                .unwrap()
                .result()
                .is_some()
        );
    }
    session.assert_round_trips_for_test();
}
