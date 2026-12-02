use super::*;
use crate::agent::agent_loop::active_choice::ActiveChoice;
use crate::agent::agent_loop::submission::handle_submission;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::Turn;
use crate::agent::types::UserTurnStatus;
use crate::provider::types::ProviderEvent;
use crate::tool::SchedulerEvent;

#[tokio::test]
async fn accepted_stream_failure_preserves_next_turn_reads_for_submission() {
    for failure in [
        None,
        Some(ProviderEvent::Error(
            crate::provider::types::ProviderError::Network {
                message: "connection lost".into(),
                retryable: true,
            },
        )),
    ] {
        let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
        let read = Arc::new(HoldTool::new("read").output("next context"));
        let (calls_tx, mut calls) = mpsc::unbounded_channel();
        let mut harness = LoopHarness::root(
            ChannelProvider(calls_tx),
            Arc::new(inert_provider()),
            vec![
                shell.clone() as Arc<dyn crate::tool::Tool>,
                read.clone() as Arc<dyn crate::tool::Tool>,
            ],
        );
        let (call, _) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;

        // The next turn's read is now running (held), and the still-open stream
        // then fails: the shell call must be cancelled, but the user's
        // preparation must survive and still reach the next provider call.
        harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "next @next.txt".into(),
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
            .await
            .unwrap();
        match failure {
            Some(event) => call.send(event).unwrap(),
            None => drop(call),
        }
        harness
            .session_until(|session| {
                provider_tool(session, "shell")
                    .is_some_and(|tool| tool.status() == ToolItemStatus::Cancelled)
            })
            .await;
        read.release.notify_one();

        let ready = harness
            // The turn may already be a provider attempt by the time the view is read.
            .session_until(|session| matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if matches!(user.status(), UserTurnStatus::Ready | UserTurnStatus::Submitting)))
            .await;
        let session = ready;
        assert!(matches!(
            provider_tool(&session, "shell")
                .unwrap()
                .result()
                .unwrap()
                .status(),
            crate::tool::ToolStatus::Cancelled
        ));
        assert!(
            matches!(&*session.turns()[1], Turn::Assistant(turn) if turn.status() == crate::agent::types::TurnStatus::Interrupted)
        );
        // The preserved read is durable, not just in the emitted snapshot. (The
        // turn's status may already be a provider attempt by now, so only the
        // stored read output is asserted.)
        let stored = harness.record(harness.id).await;
        let Some(Turn::User(stored_user)) = stored.turns().back().map(|turn| &**turn) else {
            panic!("stored next user turn")
        };
        assert_eq!(stored_user.tool_items()[0].output(), Some("next context"));
        let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
        assert!(prompt.iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::ToolOutput {output, ..} if output.contains("next context"))));
        assert_eq!(read.executions(), 1);
        // The preserved read feeds a fresh provider call.
        tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
            .await
            .expect("next provider call after stream failure")
            .unwrap();
    }
}

#[tokio::test]
async fn drained_materialization_ignores_late_success_and_preserves_durable_text() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    let registry = Arc::new(crate::agent::projection::test_registry_at(workspace.path()));
    let tool_limits = ToolLimits::default();
    let mut work = Work::new(
        Scheduler::new(),
        &session,
        registry.clone(),
        tool_limits.clone(),
        None,
    );
    let instruction_set = InstructionSet::default();
    let skills = crate::skills::SkillCatalog::default();
    let rules = crate::agent::shell_permissions::LoopRules::None;
    runtime.replace_session_for_test(&session);
    let choice = ActiveChoice::new(
        inert_provider(),
        CallSettings::default(),
        PromptModeRegistry::built_in(),
        "code",
        None,
    )
    .unwrap();
    handle_submission(
        LoopEnv {
            catalog: None,
            instruction_set: &instruction_set,
            registry: &registry,
            tool_limits: &tool_limits,
            skills: &skills,
            rules: &rules,
        },
        &choice,
        &mut runtime,
        &mut work,
        uuid::Uuid::new_v4(),
        "read @context.txt",
        TurnActivity::Idle,
    )
    .await
    .unwrap();
    let started = loop {
        let event = work.next_event().await;
        if !matches!(event, Some(SchedulerEvent::Prepared { .. })) {
            break event;
        }
    };
    assert!(matches!(started, Some(SchedulerEvent::Started { .. })));
    // Reducing a started user read acknowledges it to the scheduler.
    work.reduce(&mut runtime, started).unwrap();
    let late_success = work.next_event().await;
    assert!(matches!(
        &late_success,
        Some(SchedulerEvent::Finished {
            result: crate::tool::ToolResult::Completed { .. },
            ..
        })
    ));
    work.drain(&mut runtime).await.unwrap();
    work.reduce(&mut runtime, late_success).unwrap();
    session = runtime.session().clone();
    let Turn::User(user) = &*session.turns()[0] else {
        panic!("expected user")
    };
    assert_eq!(user.status(), UserTurnStatus::Materializing);
    assert!(user.tool_items().is_empty());
    runtime.flush().await.unwrap();
    assert_eq!(
        store.read(session.id()).unwrap().session.turns(),
        session.turns()
    );
}
