use super::*;

#[test]
fn shell_approval_replaces_composer_and_sends_only_approval_commands() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let first_id = uuid::Uuid::new_v4();
    let second_id = uuid::Uuid::new_v4();
    let session = session_awaiting(
        Session::default(),
        vec![
            awaiting_item(
                first_id,
                "Run shell command",
                serde_json::json!({"command":"printf first","timeout_ms":50,"workspace_root":"/workspace","shell":"/bin/sh"}),
                None,
            ),
            awaiting_item(
                second_id,
                "Run shell command",
                serde_json::json!({"command":"printf second","timeout_ms":120_000,"workspace_root":"/workspace","shell":"/bin/sh"}),
                None,
            ),
        ],
    );
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();

    model.publish(session.clone());
    model.submit_composer("must not enqueue".to_string());
    model.decide_by_key(Decision::Approve { note: None });

    assert_eq!(model.app.focus(), Some(&Id::Approval));
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SessionCommand {
            session_id: session.id(),
            command: Box::new(Command::ToolApproval {
                tool_item_id: first_id,
                decision: Decision::Approve { note: None },
            })
        }
    );
    assert!(rx.try_recv().is_err());

    // Each decision takes effect on its own, with no confirm step: the prompt moves on to the
    // call still open, and the decided one is marked sent in the tab strip.
    let next = frame_text(&mut model);
    assert!(next.contains("… Run shell command"), "{next}");
    assert!(next.contains("printf"), "{next}");
    assert!(!next.contains("Sent; waiting for the agent"), "{next}");
    model.decide_by_key(Decision::Deny { note: None });
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SessionCommand {
            session_id: session.id(),
            command: Box::new(Command::ToolApproval {
                tool_item_id: second_id,
                decision: Decision::Deny { note: None },
            })
        }
    );
    assert!(rx.try_recv().is_err());
}
