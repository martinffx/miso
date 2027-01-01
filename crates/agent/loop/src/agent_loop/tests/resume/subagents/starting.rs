//! A Subagent that a stop of Miso left open, while its coordinator is still starting it again.

use super::*;
use crate::subagents::{ChildEnd, CoordinatorConfig, LaunchContext, SubagentCoordinator};
use miso_core::definitions::AgentCatalog;
use miso_core::shell_permissions::ShellPermissions;
use miso_tools::SharedAdmission;
use std::sync::Weak;

/// A coordinator starting the Subagent of `restart` again with a provider that never resolves,
/// returned once it is waiting for that provider, with a handle on the first turn, if it has one,
/// of the Session it was handed.
async fn starting_again(
    restart: &Restart,
) -> (SubagentCoordinator, ChildEvents, Option<Weak<Turn>>) {
    let child = restart
        .store
        .children(restart.id)
        .unwrap()
        .remove(0)
        .session;
    let handed = child.turns().front().map(Arc::downgrade);
    let (resolving, mut entered) = mpsc::unbounded_channel();
    let (coordinator, mut events) = SubagentCoordinator::start_with(
        CoordinatorConfig {
            delegating_session_id: restart.id,
            env: miso_core::project::ClientEnv::default(),
            store: restart.store.clone(),
            catalog: Arc::new(AgentCatalog::default()),
            limits: ToolLimits::default(),
            admission: SharedAdmission::new(NonZeroUsize::MIN),
            max_concurrent: 1,
            shell_rules: ShellPermissions::prompt_always(),
            models: miso_core::model_catalog::ModelCatalog::empty(),
            auto_approval: None,
        },
        move |_| {
            resolving.send(()).unwrap();
            std::future::pending::<Result<Arc<PromptProvider>, AgentError>>()
        },
        miso_session::ChildFeeds::default(),
    );
    coordinator.handle().continue_assignment(
        child,
        Some(LaunchContext {
            settings: miso_core::types::CallSettings::on_openai(),
            mode: miso_core::prompt::PromptModeRegistry::built_in()
                .get("code")
                .unwrap()
                .clone(),
            instructions: Default::default(),
            tools: Arc::default(),
        }),
    );
    soon(entered.recv()).await.unwrap();
    let started = events.try_recv();
    assert!(
        matches!(started, Ok(crate::subagents::ChildEvent::Started { .. })),
        "{started:?}"
    );
    (coordinator, events, handed)
}

type ChildEvents = mpsc::UnboundedReceiver<crate::subagents::ChildEvent>;

#[tokio::test]
async fn a_subagent_still_starting_when_its_root_closes_is_continued_by_the_next_open() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    let before = log_of(&restart.store, restart.id, id);
    let (coordinator, _events, _) = starting_again(&restart).await;

    soon(coordinator.shutdown()).await.unwrap();

    assert_eq!(log_of(&restart.store, restart.id, id), before);
    let mut second = run(&restart, Vec::new(), RootOptions::default());
    answer(&next_call(&mut second.child_calls).await.1, "found");
    second.answer_result().await;
}

#[tokio::test]
async fn a_subagent_stopped_while_still_starting_logs_the_stop_and_settles_cancelled() {
    let delegated = delegated(Vec::new(), 1).await;
    let id = delegated.children[0];
    let restart = Restart::of(&delegated.first).await;
    let (coordinator, _events, _) = starting_again(&restart).await;

    soon(coordinator.drain(ChildEnd::Stop, false))
        .await
        .unwrap();

    let log = log_of(&restart.store, restart.id, id);
    assert!(log.contains(STOPPED), "{log}");
    let child = restart.store.read_child(restart.id, id).unwrap().session;
    assert!(matches!(
        delegation(&child).outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
}

#[tokio::test]
async fn the_session_a_subagent_is_started_again_from_is_not_held_by_its_loop() {
    let delegated = delegated_and_reading().await;
    let restart = Restart::of(&delegated.first).await;

    let (_coordinator, _events, handed) = starting_again(&restart).await;

    assert!(handed.expect("a turn to watch").upgrade().is_none());
}
