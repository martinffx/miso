use super::*;
use miso_core::types::apply_certain_decider;
use miso_core::types::apply_decider;
use miso_core::types::apply_start_assistant_turn;

#[tokio::test]
async fn each_shell_decision_takes_effect_without_a_confirm_step() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("first", "printf first >> executions"),
            ("second", "printf second >> executions"),
        ])],
    );
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    agent.assert_no_execution(&marker).await;

    // Approving the first call runs it at once while its sibling still waits.
    agent
        .commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let midway = wait_for_snapshot(500, |session| {
        session.tool_item_status(waiting.calls[0].tool_item_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert_eq!(
        midway.tool_item_status(waiting.calls[1].tool_item_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "first");
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);

    // The last decision settles the response, which continues without any further command.
    agent
        .commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
    assert_eq!(fs::read_to_string(marker).unwrap(), "firstsecond");
    for call in waiting.calls {
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Completed)
        );
    }
}

#[tokio::test]
async fn approval_and_denial_notes_reach_the_model_and_the_turn_continues() {
    use miso_core::projection::PromptTurn;
    use miso_core::types::ApprovalNote;
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("approved", "printf ran"),
            ("denied", "printf forbidden > denied-marker"),
        ])],
    );
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    agent
        .commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve {
                note: Some(ApprovalNote::parse("looks fine").unwrap()),
            },
        })
        .unwrap();
    agent
        .commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Deny {
                note: Some(ApprovalNote::parse("too risky").unwrap()),
            },
        })
        .unwrap();
    let session = wait_for_snapshot(5000, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    agent.shutdown().await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert!(
        tools[0]
            .model_output()
            .unwrap()
            .ends_with("User note: looks fine")
    );
    assert_eq!(tools[1].status(), ToolItemStatus::Denied);
    assert!(
        tools[1]
            .model_output()
            .unwrap()
            .ends_with("denied by user: too risky")
    );
    assert!(!workspace.path().join("denied-marker").exists());
    // The last decision settled the response, which continued once with both results.
    assert_eq!(prompts.len(), 2);
    let outputs: Vec<&str> = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    assert!(outputs[0].ends_with("User note: looks fine"), "{outputs:?}");
    assert!(
        outputs[1].ends_with("denied by user: too risky"),
        "{outputs:?}"
    );
}

#[tokio::test]
async fn shell_cancellation_revokes_the_authority_of_waiting_calls() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("first", "printf first >> executions"),
            ("second", "printf second >> executions"),
        ])],
    );
    agent
        .commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "cancel commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    agent.commands.send(cancel_current()).unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;
    for call in &waiting.calls {
        agent
            .commands
            .send(Action::ToolApproval {
                tool_item_id: call.tool_item_id,
                decision: Decision::Approve { note: None },
            })
            .unwrap();
    }
    // A decision for a call that is no longer waiting is a no-op.
    agent.assert_no_execution(&marker).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
    assert!(!marker.exists());
    for call in waiting.calls {
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Cancelled)
        );
    }
}

#[tokio::test]
async fn restored_shell_calls_cannot_regain_execution_authority() {
    for status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ] {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let marker = workspace.path().join("executions");
        let store = session_store(state.path());
        let (_runtime, mut session) = start_runtime(store.clone(), StartupSessionMode::New);
        let turn_id = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new("old command"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
        let selected = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
        apply_decider(&mut session, |s| {
            s.mark_submitting_user_turns_done(&selected)
        })
        .unwrap();
        apply_start_assistant_turn(&mut session).unwrap();
        apply_certain_decider(&mut session, |s| s.record_mode("code"));
        let tool_item_id = apply_decider(&mut session, |s| {
            s.append_provider_tool_call(
                "old",
                "call_old",
                "shell",
                r#"{"command":"printf stale >> executions","timeout_ms":5000}"#,
            )
        })
        .unwrap();
        let mut gate = miso_core::tool::GateRequest::new(
            serde_json::json!({"command":"printf stale >> executions", "timeout_ms":5000}),
        );
        gate.approval = Some(miso_core::tool::ApprovalRequest {
            subject: miso_core::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        });
        apply_decider(&mut session, |s| {
            s.prepare_provider_tool(tool_item_id, gate)
        })
        .unwrap();
        if status != ToolItemStatus::AwaitingApproval {
            apply_decider(&mut session, |s| {
                s.approve_provider_tool(tool_item_id, miso_core::types::Approver::Auto)
            })
            .unwrap();
        }
        if status == ToolItemStatus::Running {
            apply_decider(&mut session, |s| s.start_provider_tool_item(tool_item_id)).unwrap();
        }
        assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
        seed_record(&store, &stored_record(session.clone(), chrono::Utc::now()));
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(status)
        );

        flush_store(&store).await;
        // A call that was running is not run again; the model is told and answers. One that had
        // not started is asked again, whatever approved it before.
        let running = status == ToolItemStatus::Running;
        let expected = if running {
            ToolItemStatus::Interrupted
        } else {
            ToolItemStatus::AwaitingApproval
        };
        let agent = ShellTestAgent::start(
            &store,
            workspace.path(),
            StartupSessionMode::Resume(session.id()),
            if running {
                vec![StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])]
            } else {
                vec![]
            },
        );
        wait_for_snapshot(500, |session| {
            session.tool_item_status(tool_item_id) == Some(expected)
        })
        .await;
        // An approval arriving late for a call that was running is refused. A call asked again
        // takes a new one, so none is sent for it here.
        if running {
            agent
                .commands
                .send(Action::ToolApproval {
                    tool_item_id,
                    decision: Decision::Approve { note: None },
                })
                .unwrap();
        }
        agent.assert_no_execution(&marker).await;
        assert_eq!(
            agent.observations.prompts.lock().unwrap().len(),
            usize::from(running)
        );
        agent.shutdown().await;
        assert!(!marker.exists(), "restored {status:?} call executed");
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(if running {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            })
        );
    }
}
