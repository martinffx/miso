use super::harness::ChannelProvider;
use super::*;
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
                delegating_session_id: id,
                store,
                catalog: Arc::new(AgentCatalog::default()),
                limits: ToolLimits::default(),
                admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                max_concurrent: 1,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            },
            |_| async { Ok(Arc::new(UnusedProvider)) },
        )
    };
    dead.shutdown_background();
    coordinator
}

#[tokio::test]
async fn clear_with_a_closed_coordinator_fails_and_leaves_the_session_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (mut runtime, mut view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let state =
        crate::config::ConfigState::for_test(Default::default(), &dir.path().join("m.toml"));
    runtime.change(|draft| draft.live_mut().set_config(Arc::new(state)));
    let root = view.observe().id();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| closed_coordinator(store.clone(), id)),
    );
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
    next_delivery_event(&mut view, streaming).await;

    commands
        .send(Command::request(
            root,
            Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            },
        ))
        .unwrap();

    let result = tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .expect("the loop ends")
        .expect("agent loop panicked");
    assert!(matches!(
        result,
        Err(AgentError::Other(message)) if message.contains("closed")
    ));
    let published = view.observe();
    assert_eq!(published.id(), root, "the old Session was replaced");
    assert!(streaming(&published), "the old Session's turn was stopped");
}
