use super::*;
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::{Decision, Reply};
use crate::agent::types::RunOutcome;
use crate::project::Project;
use crate::provider::types::ProviderEvent;
use futures::Stream;
use std::num::NonZeroUsize;
use std::pin::Pin;

struct Pending;
impl Provider for Pending {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::pending())
    }
}
pub(super) fn context() -> LaunchContext {
    LaunchContext {
        settings: CallSettings::default(),
        mode: crate::prompt::PromptModeRegistry::built_in()
            .get("code")
            .unwrap()
            .clone(),
        instructions: InstructionSet::default(),
        tools: Arc::new(ToolRegistry::default()),
    }
}
pub(super) fn request() -> SpawnRequest {
    SpawnRequest {
        definition: "general".into(),
        assignment: "inspect".into(),
        label: "inspection".into(),
        spawn_tool_call_id: Uuid::new_v4().to_string(),
    }
}
fn fixture(
    limit: usize,
) -> (
    tempfile::TempDir,
    SubagentCoordinator,
    mpsc::UnboundedReceiver<ChildEvent>,
    SessionStore,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        dir.path().to_owned(),
        Project::from_cwd(dir.path()).unwrap(),
    );
    let config = CoordinatorConfig {
        env: crate::project::ClientEnv::default(),
        models: crate::model_catalog::ModelCatalog::empty(),
        delegating_session_id: Uuid::new_v4(),
        store: store.clone(),
        catalog: Arc::new(AgentCatalog::default()),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
        max_concurrent: limit,
        shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        auto_approval: None,
    };
    let (owner, events) = SubagentCoordinator::start_with(
        config,
        |_| async { Ok(Arc::new(Pending)) },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    (dir, owner, events, store)
}
#[tokio::test]
async fn concurrent_launches_reserve_four_slots_and_reject_fifth() {
    let (_dir, owner, _events, store) = fixture(4);
    let mut launches = tokio::task::JoinSet::new();
    for _ in 0..5 {
        let handle = owner.handle();
        launches.spawn(async move { handle.spawn(request(), context()).await });
    }
    let mut receipts = vec![];
    let mut failures = 0;
    while let Some(result) = launches.join_next().await {
        match result.unwrap() {
            Ok(receipt) => receipts.push(receipt),
            Err(_) => failures += 1,
        }
    }
    assert_eq!(receipts.len(), 4);
    assert_eq!(failures, 1);
    let parent = owner.delegating_session_id;
    for receipt in &receipts {
        assert!(
            store
                .read_child(parent, receipt.child_session_id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .is_none()
        );
    }
    owner.shutdown().await.unwrap();
    for receipt in receipts {
        assert!(matches!(
            store
                .read_child(parent, receipt.child_session_id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome()
                .cloned(),
            Some(RunOutcome::Cancelled { .. })
        ));
    }
}
/// The root must never hold a child id with no log behind it, so the child's `Created` line is
/// written and awaited before the receipt is sent.
#[tokio::test]
async fn the_child_record_exists_when_the_receipt_arrives() {
    let (_dir, owner, _events, store) = fixture(1);
    let receipt = owner.handle().spawn(request(), context()).await.unwrap();
    let record = store
        .read_child(owner.delegating_session_id, receipt.child_session_id)
        .expect("the record is on disk before the root receives the receipt");
    assert!(!record.session.delegation().unwrap().is_settled());
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn targeted_stop_is_idempotent_and_rejects_foreign_ids() {
    let (_dir, owner, mut events, _store) = fixture(2);
    let handle = owner.handle();
    let a = handle.spawn(request(), context()).await.unwrap();
    let b = handle.spawn(request(), context()).await.unwrap();
    assert!(handle.stop(Uuid::new_v4()).await.is_err());
    assert_eq!(
        handle.stop(a.child_session_id).await.unwrap(),
        StopStatus::Cancelling
    );
    loop {
        if let ChildEvent::Finished {
            child_session_id, ..
        } = events.recv().await.unwrap()
        {
            assert_eq!(child_session_id, a.child_session_id);
            break;
        }
    }
    assert_eq!(
        handle.stop(a.child_session_id).await.unwrap(),
        StopStatus::Idle(RunOutcome::Cancelled {
            incomplete_response: String::new()
        })
    );
    assert_eq!(
        handle.stop(b.child_session_id).await.unwrap(),
        StopStatus::Cancelling
    );
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn validation_and_persistence_failure_release_reservation() {
    let (dir, owner, _events, store) = fixture(1);
    let handle = owner.handle();
    let mut bad = request();
    bad.definition = "missing".into();
    assert!(handle.spawn(bad, context()).await.is_err());
    // Make the store root unusable after project identification.
    let moved = dir.path().with_extension("blocked-test");
    std::fs::rename(dir.path(), &moved).unwrap();
    std::fs::write(dir.path(), "blocked").unwrap();
    assert!(handle.spawn(request(), context()).await.is_err());
    std::fs::remove_file(dir.path()).unwrap();
    std::fs::rename(&moved, dir.path()).unwrap();
    let receipt = handle.spawn(request(), context()).await.unwrap();
    assert_eq!(
        store.children(owner.delegating_session_id).unwrap().len(),
        1
    );
    assert!(
        store
            .read_child(owner.delegating_session_id, receipt.child_session_id)
            .is_ok()
    );
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn cancel_all_drains_and_allows_new_work_with_original_attribution() {
    let (_dir, owner, mut events, store) = fixture(1);
    let handle = owner.handle();
    let a = handle.spawn(request(), context()).await.unwrap();
    owner.cancel_all().await.unwrap();
    handle.confirm(a.child_session_id, Confirmation::Imported);
    assert!(
        store
            .read_child(owner.delegating_session_id, a.child_session_id)
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned()
            .is_some()
    );
    let b = handle.spawn(request(), context()).await.unwrap();
    assert_ne!(a.child_session_id, b.child_session_id);
    let parent = owner.delegating_session_id;
    owner.shutdown().await.unwrap();
    while let Some(event) = events.recv().await {
        match event {
            ChildEvent::Session {
                delegating_session_id,
                ..
            }
            | ChildEvent::Finished {
                delegating_session_id,
                ..
            } => assert_eq!(delegating_session_id, parent),
            ChildEvent::RememberRules { .. } | ChildEvent::MessageSettled { .. } => {}
        }
    }
    assert!(handle.spawn(request(), context()).await.is_err());
}
fn config(dir: &tempfile::TempDir) -> CoordinatorConfig {
    CoordinatorConfig {
        env: crate::project::ClientEnv::default(),
        models: crate::model_catalog::ModelCatalog::empty(),
        delegating_session_id: Uuid::new_v4(),
        store: SessionStore::for_test(
            dir.path().to_owned(),
            Project::from_cwd(dir.path()).unwrap(),
        ),
        catalog: Arc::new(AgentCatalog::default()),
        limits: ToolLimits::default(),
        admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
        max_concurrent: 1,
        shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
        auto_approval: None,
    }
}
#[tokio::test]
async fn shutdown_cancels_pending_credentials_without_waiting_for_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let store = config.store.clone();
    let parent = config.delegating_session_id;
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let (owner, _events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let signal = signal.clone();
            async move {
                signal.notify_one();
                std::future::pending::<Result<Arc<Pending>, AgentError>>().await
            }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let handle = owner.handle();
    let launch = tokio::spawn(async move { handle.spawn(request(), context()).await });
    entered.notified().await;
    // A queued fifth-style request cannot wait for credential resolution either.
    assert!(
        owner
            .handle()
            .spawn(request(), context())
            .await
            .unwrap_err()
            .to_string()
            .contains("agents.max_concurrent")
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), owner.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(launch.await.unwrap().is_err());
    assert!(store.children(parent).unwrap().is_empty());
}
#[tokio::test]
async fn credentials_failure_leaves_no_orphan_and_releases_slot() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let store = config.store.clone();
    let parent = config.delegating_session_id;
    let attempts = AtomicUsize::new(0);
    let (owner, _events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let fail = attempts.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                if fail {
                    Err(AgentError::Config("credentials unavailable".into()))
                } else {
                    Ok(Arc::new(Pending))
                }
            }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    assert!(owner.handle().spawn(request(), context()).await.is_err());
    assert!(store.children(parent).unwrap().is_empty());
    owner.handle().spawn(request(), context()).await.unwrap();
    owner.shutdown().await.unwrap();
    assert_eq!(store.children(parent).unwrap().len(), 1);
}
#[tokio::test]
async fn abandoned_startup_receipt_prevents_model_execution() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let store = config.store.clone();
    let parent = config.delegating_session_id;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (signal, gate) = (entered.clone(), release.clone());
    let (owner, mut events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let (signal, gate) = (signal.clone(), gate.clone());
            async move {
                signal.notify_one();
                gate.notified().await;
                Ok(Arc::new(Pending))
            }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let handle = owner.handle();
    let launch = tokio::spawn(async move { handle.spawn(request(), context()).await });
    entered.notified().await;
    launch.abort();
    let _ = launch.await;
    release.notify_one();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), events.recv())
            .await
            .is_err(),
        "abandoned startup must not begin model execution"
    );
    owner.shutdown().await.unwrap();
    assert!(store.children(parent).unwrap().is_empty());
}
#[tokio::test]
async fn root_owner_drop_closes_cloned_handles_and_drains_children() {
    let (_dir, owner, mut events, store) = fixture(1);
    let handle = owner.handle();
    let receipt = handle.spawn(request(), context()).await.unwrap();
    let parent = owner.delegating_session_id;
    drop(owner);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Some(event) = events.recv().await {
            if let ChildEvent::Finished {
                child_session_id,
                result,
                ..
            } = event
            {
                assert_eq!(child_session_id, receipt.child_session_id);
                assert!(result.is_ok());
            }
        }
    })
    .await
    .unwrap();
    assert!(
        store
            .read_child(parent, receipt.child_session_id)
            .unwrap()
            .session
            .delegation()
            .unwrap()
            .outcome()
            .cloned()
            .is_some()
    );
    assert!(handle.spawn(request(), context()).await.is_err());
}
#[tokio::test]
async fn a_command_is_delivered_only_to_a_running_child() {
    let (_dir, owner, _events, _store) = fixture(1);
    let id = owner
        .handle()
        .spawn(request(), context())
        .await
        .unwrap()
        .child_session_id;
    let approval = || Action::ToolApproval {
        tool_item_id: Uuid::new_v4(),
        decision: Decision::Approve { note: None },
    };
    let command = |id, action| {
        let (reply, _receiver) = ReplySender::channel();
        owner.command(id, Uuid::new_v4(), reply, action)
    };
    assert_eq!(
        command(id, approval()).await.unwrap(),
        ChildCommand::Delivered
    );
    assert_eq!(
        command(Uuid::new_v4(), approval()).await.unwrap(),
        ChildCommand::Unknown
    );
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn model_execution_observes_durable_startup_and_completion_releases_capacity() {
    struct Completed {
        store: SessionStore,
        delegating_session_id: Uuid,
    }
    impl Provider for Completed {
        async fn stream(
            &self,
            scope: &crate::provider::types::CallScope,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
            let record = self
                .store
                .read_child(self.delegating_session_id, scope.session_id)
                .expect("startup must be durable before inference");
            assert_eq!(
                record.session.delegation().unwrap().color,
                Some(crate::agent::types::AgentColor::Purple)
            );
            assert_eq!(record.session.delegation().unwrap().definition, "Reviewer");
            Box::pin(futures::stream::iter([
                ProviderEvent::TextDelta("done".into()),
                ProviderEvent::Done {
                    stop_reason: crate::provider::types::StopReason::EndTurn,
                },
            ]))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(&dir);
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    std::fs::write(
        dir.path().join("agents/review.md"),
        "---\nname: Reviewer\ncolor: purple\ndescription: Review\n---\nReview.",
    )
    .unwrap();
    config.catalog = Arc::new(AgentCatalog::load(
        &dir.path().join("miso.toml"),
        dir.path(),
        &crate::config::ProviderTable::built_in(),
    ));
    let request = || SpawnRequest {
        definition: "Reviewer".into(),
        ..request()
    };
    let store = config.store.clone();
    let provider_store = store.clone();
    let delegating_session_id = config.delegating_session_id;
    let (owner, mut events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            let store = provider_store.clone();
            async move {
                Ok(Arc::new(Completed {
                    store,
                    delegating_session_id,
                }))
            }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let first = owner.handle().spawn(request(), context()).await.unwrap();
    loop {
        if let ChildEvent::Finished {
            child_session_id,
            result,
            ..
        } = events.recv().await.unwrap()
        {
            assert_eq!(child_session_id, first.child_session_id);
            assert!(
                matches!(result.unwrap().delegation().unwrap().outcome().cloned(), Some(RunOutcome::Completed { ref response }) if response == "done")
            );
            break;
        }
    }
    owner
        .handle()
        .confirm(first.child_session_id, Confirmation::Imported);
    assert_eq!(
        owner.handle().stop(first.child_session_id).await.unwrap(),
        StopStatus::Idle(RunOutcome::Completed {
            response: "done".into()
        })
    );
    let (reply, _receiver) = ReplySender::channel();
    assert_eq!(
        owner
            .command(
                first.child_session_id,
                Uuid::new_v4(),
                reply,
                Action::Cancel {
                    turn_id: Uuid::nil()
                }
            )
            .await
            .unwrap(),
        ChildCommand::NotWaiting
    );
    let second = owner.handle().spawn(request(), context()).await.unwrap();
    assert_ne!(first.child_session_id, second.child_session_id);
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn rapid_child_deltas_reach_the_root_as_fewer_versions_but_deliver_the_final_state() {
    const DELTAS: usize = 200;
    // A real (short) pause partway through lets the root look in the middle of the burst, not
    // only before and after it.
    struct Bursty;
    impl Provider for Bursty {
        async fn stream(
            &self,
            _: &crate::provider::types::CallScope,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
            Box::pin(futures::stream::unfold(0usize, |i| async move {
                if i == DELTAS / 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                }
                if i < DELTAS {
                    Some((ProviderEvent::TextDelta(format!("{i} ")), i + 1))
                } else if i == DELTAS {
                    Some((
                        ProviderEvent::Done {
                            stop_reason: crate::provider::types::StopReason::EndTurn,
                        },
                        i + 1,
                    ))
                } else {
                    None
                }
            }))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (owner, mut events) = SubagentCoordinator::start_with(
        config(&dir),
        |_| async { Ok(Arc::new(Bursty)) },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let receipt = owner.handle().spawn(request(), context()).await.unwrap();

    let mut snapshot_count = 0usize;
    let mut last_response = String::new();
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("child must settle within the timeout")
            .unwrap()
        {
            ChildEvent::Session { session, .. } => {
                snapshot_count += 1;
                if let Some(crate::agent::types::Turn::Assistant(turn)) =
                    session.turns().back().map(|turn| &**turn)
                {
                    last_response = turn.response_text();
                }
            }
            ChildEvent::Finished {
                child_session_id,
                result,
                ..
            } => {
                assert_eq!(child_session_id, receipt.child_session_id);
                let outcome = result.unwrap().delegation().unwrap().outcome().cloned();
                if let Some(RunOutcome::Completed { response }) = outcome {
                    last_response = response;
                }
                break;
            }
            _ => {}
        }
    }
    assert!(
        snapshot_count > 0,
        "the root must see the child's Session while the child is still working"
    );
    // ChildFollower folds the updates queued since its last look into one version, so a burst of
    // deltas reaches the root as fewer versions than deltas.
    assert!(
        snapshot_count < DELTAS,
        "expected {DELTAS} deltas to reach the root as fewer versions, got {snapshot_count}"
    );
    let expected_final: String = (0..DELTAS).map(|i| format!("{i} ")).collect();
    assert_eq!(last_response, expected_final);
    owner.shutdown().await.unwrap();
}
#[tokio::test]
async fn terminal_stop_survives_coordinator_recreation_without_accepting_foreign_children() {
    let (dir, owner, _events, store) = fixture(1);
    let parent = owner.delegating_session_id;
    let id = owner
        .handle()
        .spawn(request(), context())
        .await
        .unwrap()
        .child_session_id;
    owner.shutdown().await.unwrap();
    let mut resumed_config = config(&dir);
    resumed_config.delegating_session_id = parent;
    let (resumed, _events) = SubagentCoordinator::start_with(
        resumed_config,
        |_| async { Ok(Arc::new(Pending)) },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    assert_eq!(
        resumed.handle().stop(id).await.unwrap(),
        StopStatus::Idle(
            store
                .read_child(parent, id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .clone()
                .unwrap()
        )
    );
    resumed.shutdown().await.unwrap();
    let (foreign, _events) = SubagentCoordinator::start_with(
        config(&dir),
        |_| async { Ok(Arc::new(Pending)) },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    assert!(foreign.handle().stop(id).await.is_err());
    foreign.shutdown().await.unwrap();
}

#[tokio::test]
async fn concurrent_stop_lookups_for_the_same_unknown_id_both_resolve() {
    // The store-read fallback in Stop now runs through spawn_blocking and
    // rejoins via a JoinSet, so two Stop requests for the same id can have
    // lookups in flight at once; both must still resolve correctly rather
    // than panicking or leaving one hanging.
    let (_dir, owner, _events, _store) = fixture(1);
    let unknown = uuid::Uuid::new_v4();
    let handle = owner.handle();
    let first = handle.clone();
    let second = handle.clone();
    let (a, b) = tokio::join!(
        tokio::spawn(async move { first.stop(unknown).await }),
        tokio::spawn(async move { second.stop(unknown).await }),
    );
    assert!(a.unwrap().is_err());
    assert!(b.unwrap().is_err());
    owner.shutdown().await.unwrap();
}
/// A caller that goes away after the provider resolves but before the receipt is sent leaves a
/// launched child nobody will run. Its Cancelled outcome must be on disk by the time the root
/// hears about it, or the root would import a result the record does not hold.
#[tokio::test]
async fn a_cancelled_launch_is_on_disk_before_the_root_imports_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(&dir);
    let store = config.store.clone();
    let parent = config.delegating_session_id;
    let caller: Arc<std::sync::Mutex<Option<tokio::task::AbortHandle>>> = Arc::default();
    let hook = caller.clone();
    let (owner, mut events) = SubagentCoordinator::start_with(
        config,
        move |_| {
            // The caller goes away just as the provider resolves, before the receipt is sent.
            if let Some(caller) = hook.lock().unwrap().take() {
                caller.abort();
            }
            async { Ok(Arc::new(Pending)) }
        },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let handle = owner.handle();
    let launch = tokio::spawn(async move { handle.spawn(request(), context()).await });
    *caller.lock().unwrap() = Some(launch.abort_handle());
    let _ = launch.await;

    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let ChildEvent::Finished {
                child_session_id,
                result,
                ..
            } = events.recv().await.unwrap()
            {
                break (child_session_id, result);
            }
        }
    })
    .await
    .expect("the cancelled launch finishes");
    let (child, result) = finished;
    let settled = result.unwrap();
    assert!(matches!(
        settled.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    let stored = store.read_child(parent, child).unwrap().session;
    assert!(matches!(
        stored.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    owner.shutdown().await.unwrap();
}
/// The root sees a child as soon as it exists, and is told again only when the child changes.
#[tokio::test]
async fn the_forwarder_sends_the_first_session_at_once_and_never_repeats_an_unchanged_one() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, mut events) = SubagentCoordinator::start_with(
        config(&dir),
        |_| async { Ok(Arc::new(Pending)) },
        crate::agent::live_session::attach::ChildFeeds::default(),
    );
    let receipt = owner.handle().spawn(request(), context()).await.unwrap();

    let first = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
        .await
        .expect("the child's first Session is forwarded immediately")
        .unwrap();
    let ChildEvent::Session { session: first, .. } = first else {
        panic!("expected the child's Session first");
    };
    assert_eq!(first.id(), receipt.child_session_id);

    // The child is idle (its provider never answers), so nothing further changes: whatever
    // follows must differ from what was already forwarded, and then the stream goes quiet.
    let mut previous = first;
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(200), events.recv()).await
    {
        if let ChildEvent::Session { session, .. } = event {
            assert!(!session.same(&previous), "an unchanged child was forwarded");
            previous = session;
        }
    }
    owner.shutdown().await.unwrap();
}

fn active_child(
    commands: mpsc::UnboundedSender<Command>,
    servicing: bool,
    replies: SharedReplies,
) -> ActiveChild {
    ActiveChild {
        commands,
        servicing: Arc::new(AtomicBool::new(servicing)),
        replies,
        definition: "general".into(),
    }
}

/// A retry sent while a child has stopped servicing but has settled the request is replayed from
/// the shared index, never flipped into a refusal.
#[test]
fn a_stopped_child_replays_a_settled_reply_instead_of_refusing() {
    let id = Uuid::new_v4();
    let (commands, _commands_rx) = mpsc::unbounded_channel();
    let request_id = Uuid::new_v4();
    let replies: SharedReplies = Arc::default();
    let original = Reply::Rejected {
        reason: crate::agent::types::event::Rejection::TurnMoved,
    };
    replies.lock().unwrap().insert(request_id, original.clone());
    let states = HashMap::from([(
        id,
        SubagentState::Running(active_child(commands, false, replies)),
    )]);
    let (reply, mut receiver) = ReplySender::channel();
    let command = Command::Request {
        request_id,
        session_id: id,
        reply: reply.clone(),
        action: Action::SetMode("plan".into()),
    };

    let outcome = deliver_child_command(&states, id, command, &reply);

    assert_eq!(outcome, ChildCommand::Delivered);
    assert_eq!(receiver.try_recv().unwrap(), original);
}

/// The same loop, with nothing settled: the retry is refused rather than delivered to a task that
/// will never read its queue.
#[test]
fn a_stopped_child_without_a_settled_reply_is_refused() {
    let id = Uuid::new_v4();
    let (commands, _commands_rx) = mpsc::unbounded_channel();
    let states = HashMap::from([(
        id,
        SubagentState::Running(active_child(commands, false, SharedReplies::default())),
    )]);
    let (reply, _receiver) = ReplySender::channel();
    let command = Command::Request {
        request_id: Uuid::new_v4(),
        session_id: id,
        reply: reply.clone(),
        action: Action::SetMode("plan".into()),
    };

    assert_eq!(
        deliver_child_command(&states, id, command, &reply),
        ChildCommand::NotWaiting
    );
}

/// A child whose queue has closed (its loop gone) but whose entry is still active: nothing settled,
/// so the command is refused.
#[test]
fn a_command_to_a_closed_child_queue_is_refused_when_nothing_settled() {
    let id = Uuid::new_v4();
    let (commands, commands_rx) = mpsc::unbounded_channel();
    drop(commands_rx);
    let states = HashMap::from([(
        id,
        SubagentState::Running(active_child(commands, true, SharedReplies::default())),
    )]);
    let (reply, _receiver) = ReplySender::channel();
    let command = Command::Request {
        request_id: Uuid::new_v4(),
        session_id: id,
        reply: reply.clone(),
        action: Action::SetMode("plan".into()),
    };

    assert_eq!(
        deliver_child_command(&states, id, command, &reply),
        ChildCommand::NotWaiting
    );
}
