use super::*;
use crate::agent::agent_loop::harness::ChannelProvider;
use crate::agent::live_session::attach::ChildFeeds;
use crate::agent::types::{Turn, TurnStatus};

/// A coordinator whose task is already gone: it ran on a runtime that never polled it and was
/// then shut down, so every request to it fails as closed.
fn closed_coordinator(
    store: SessionStore,
    id: uuid::Uuid,
) -> (SubagentCoordinator, mpsc::UnboundedReceiver<ChildEvent>) {
    let dead = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let coordinator = {
        let _entered = dead.enter();
        SubagentCoordinator::start_with(
            CoordinatorConfig {
                env: crate::project::ClientEnv::default(),
                models: crate::model_catalog::ModelCatalog::empty(),
                auto_approval: None,
                delegating_session_id: id,
                store,
                catalog: Arc::new(AgentCatalog::default()),
                limits: ToolLimits::default(),
                admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                max_concurrent: 1,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            },
            |_| async { Ok(Arc::new(UnusedProvider)) },
            ChildFeeds::default(),
        )
    };
    dead.shutdown_background();
    coordinator
}

#[tokio::test]
async fn cancel_with_a_closed_coordinator_reports_it_interrupts_the_turn_and_ends_the_loop() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let root = follower.session().id();
    let children = RootSubagents::new(closed_coordinator(store.clone(), root));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let (commands, input) = mpsc::unbounded_channel();
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            catalog: Some(Arc::new(AgentCatalog::default())),
            subagents: Some(children),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            ChannelProvider(calls_tx),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));

    commands
        .send(Command::request(
            root,
            Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "work".into(),
            },
        ))
        .unwrap();
    let call = calls.recv().await.unwrap();
    call.send(ProviderEvent::TextDelta("working".into()))
        .unwrap();
    let streaming = |session: &Session| {
        matches!(session.turns().back().map(|turn| &**turn), Some(Turn::Assistant(turn))
            if turn.status() == TurnStatus::Streaming)
    };
    next_delivery_event(&mut follower, streaming).await;

    let turn_id = follower.session().turns().back().unwrap().id();
    commands
        .send(Command::request(root, Action::Cancel { turn_id }))
        .unwrap();

    // The Cancel stops the turn and reports the closed coordinator; draining it then fails.
    next_delivery_event(&mut follower, |session| {
        let reported = session
            .live()
            .error()
            .is_some_and(|error| error.to_string().contains("closed"));
        reported
            && matches!(session.turns().back().map(|turn| &**turn), Some(Turn::Assistant(turn))
                if turn.status() == TurnStatus::Interrupted)
    })
    .await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .expect("the loop ends")
        .expect("agent loop panicked");
    assert!(matches!(
        result,
        Err(AgentError::Other(message)) if message.contains("closed")
    ));
}
