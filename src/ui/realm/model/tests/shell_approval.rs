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
    let mut model = Model::new_test(
        ModelOpts::test(crate::ui::theme::default_theme())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();

    model.publish(session.clone());
    model.update(UiMsg::SubmitComposer("must not enqueue".to_string()));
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

#[test]
fn shell_approval_surface_renders_agent_context_without_the_startup_warning() {
    let terminal = TestBackendTerminal::new(80, 24);
    let tool_item_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let waiting = |id| {
        session_awaiting(
            base.clone(),
            vec![awaiting_item(
                id,
                "Run shell command",
                serde_json::json!({"command":"printf hello","timeout_ms":50,"workspace_root":"/agent-workspace","shell":"/bin/agent-shell"}),
                Some(crate::tool::ShellApproval {
                    command: "printf hello".into(),
                    offer: Vec::new(),
                }),
            )],
        )
    };
    let session = waiting(tool_item_id);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    let screen = |model: &mut Model<TestBackendTerminal>| {
        model.draw();
        model
            .terminal
            .as_ref()
            .unwrap()
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };

    model.publish(session.clone());
    let first_render = screen(&mut model);
    assert!(first_render.contains("printf hello"));
    assert!(first_render.contains("Timeout: 50 ms"));
    assert!(first_render.contains("Workspace Root: /agent-workspace"));
    assert!(first_render.contains("Shell: /bin/agent-shell -c"));
    // The authority warning lives in the startup banner, never in a prompt.
    assert!(!first_render.contains("unsandboxed"));
}
