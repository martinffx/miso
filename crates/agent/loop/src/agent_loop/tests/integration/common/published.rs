use super::*;
use miso_core::types::{apply_certain_decider, apply_settings};

/// Log barriers by store, so a test can wait for the background log writer without holding the
/// `LiveSession` that the loop owns.
static FLUSHERS: Mutex<Vec<(PathBuf, FlushHandle)>> = Mutex::new(Vec::new());

thread_local! {
    /// A Client's follower of the Live Session most recently started on this test's thread. It
    /// attaches at the start, so a wait sees what a Client following all along would. Tests that
    /// wait on published state (errors, the mode) use it without threading a handle through.
    static LAST_FOLLOWER: std::cell::RefCell<Option<Follower>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The Feed of that Live Session, for reads that attach afresh.
    static LAST_FEED: std::cell::RefCell<Option<FeedHandle>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The Session the last `next_snapshot` (or the start of the Live Session) saw.
    pub(super) static SEEN_SESSION: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn remember_feed(feed: FeedHandle) {
    LAST_FEED.with(|last| *last.borrow_mut() = Some(feed.clone()));
    let mut follower = Follower::attach(feed);
    SEEN_SESSION.with(|seen| *seen.borrow_mut() = Some(follower.session()));
    LAST_FOLLOWER.with(|last| *last.borrow_mut() = Some(follower));
}

/// The Session a Client attaching to `feed` now sees.
pub(crate) fn published_on(feed: &FeedHandle) -> Session {
    Follower::attach(feed.clone()).session()
}

/// The Session a Client attaching now to the Live Session started on this thread is served. Its
/// Snapshot holds what a following Client's folded Session lacks: the open accumulation turn is
/// in memory only, so a Client reads it only from a Snapshot.
pub(crate) fn attached_now() -> Session {
    LAST_FEED.with(|last| {
        published_on(
            last.borrow()
                .as_ref()
                .expect("a Live Session was started on this thread"),
        )
    })
}

/// The error the Agent had published when a wait began. The root records errors in its live
/// state instead of sending them, so a wait fails on any error that differs from this one.
pub(super) fn error_baseline() -> Option<Arc<AgentError>> {
    last_published().live().error().cloned()
}

pub(super) fn assert_no_new_error(baseline: &Option<Arc<AgentError>>, session: &Session) {
    if let Some(error) = session.live().error() {
        assert!(
            baseline
                .as_ref()
                .is_some_and(|known| Arc::ptr_eq(known, error)),
            "unexpected agent error: {error}"
        );
    }
}

/// The Session most recently published by the Live Session started on this thread.
pub(crate) fn last_published() -> Session {
    LAST_FOLLOWER.with(|last| {
        last.borrow_mut()
            .as_mut()
            .expect("a Live Session was started on this thread")
            .session()
    })
}

/// A Cancel naming the latest turn of the Session most recently published.
pub(crate) fn cancel_current() -> Action {
    Action::Cancel {
        turn_id: last_published().current_turn_id(),
    }
}

/// Waits until a published Session satisfies `pred` and returns it.
pub(crate) async fn wait_for_published(
    timeout_ms: u64,
    pred: impl FnMut(&Session) -> bool,
) -> Session {
    // Taken out for the wait, so no borrow is held across it.
    let mut follower = LAST_FOLLOWER
        .with(|last| last.borrow_mut().take())
        .expect("a Live Session was started on this thread");
    let patience = tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    let found = follower.session_until_within(patience, pred).await;
    LAST_FOLLOWER.with(|last| *last.borrow_mut() = Some(follower));
    found
}

fn store_key(store: &SessionStore) -> PathBuf {
    store.session_path(Uuid::nil())
}

/// Registers `runtime`'s log barrier for `flush_store`. `start_runtime` does this already.
pub(crate) fn track_flush(store: &SessionStore, runtime: &LiveSession) {
    FLUSHERS
        .lock()
        .unwrap()
        .push((store_key(store), runtime.flush_handle()));
}

/// Waits until every Live Session started on `store` has written its latest durable state.
/// Call it before reading the store: saving is asynchronous.
pub(crate) async fn flush_store(store: &SessionStore) {
    let key = store_key(store);
    let handles: Vec<FlushHandle> = FLUSHERS
        .lock()
        .unwrap()
        .iter()
        .filter(|(candidate, _)| *candidate == key)
        .map(|(_, handle)| handle.clone())
        .collect();
    for handle in handles {
        handle.flush().await.unwrap();
    }
}

/// Before the UI acknowledges a rejection's restoration, a record may still exist, but only to
/// keep that restored text.
pub(crate) async fn assert_restoration_record_kept_if_present(store: &SessionStore, id: Uuid) {
    flush_store(store).await;
    if let Ok(record) = store.read(id) {
        // Either the restoration itself or the Materializing turn that resume recovers into one.
        let recoverable = record.session.turns().iter().any(|turn| {
            matches!(
                turn.as_user().map(|user| user.status()),
                Some(UserTurnStatus::Materializing)
            )
        });
        assert!(
            !record.session.pending_restorations().is_empty() || recoverable,
            "a record kept before acknowledgment must hold the restoration or recover into it"
        );
    }
}

/// Sends the acknowledgment the UI sends for `restored`'s batch, waits for the Agent to publish
/// it, then asserts the record is gone.
pub(crate) async fn acknowledge_restorations_and_assert_no_empty_root(
    commands: &RootCommands,
    restored: &Session,
    store: &SessionStore,
) {
    assert_restoration_record_kept_if_present(store, restored.id()).await;
    commands
        .send(Action::AcknowledgeRestoration {
            session_id: restored.id(),
            turn_ids: restored
                .pending_restorations()
                .iter()
                .map(|turn| turn.turn_id)
                .collect(),
        })
        .unwrap();
    wait_for_published(2000, |session| session.pending_restorations().is_empty()).await;
    assert_no_empty_root_written(store, restored.id()).await;
}

/// A root Session without turns is never left on disk once its restoration is acknowledged: one
/// that lost its last turn (a rejection or cancellation) has its record removed, so `--continue`
/// cannot resume it.
pub(crate) async fn assert_no_empty_root_written(store: &SessionStore, id: Uuid) {
    flush_store(store).await;
    assert!(
        store.read(id).is_err(),
        "a root without turns must not be on disk"
    );
}

pub(crate) fn start_runtime(
    store: SessionStore,
    mode: StartupSessionMode,
) -> (LiveSession, Session) {
    let runtime = LiveSession::start_mode(store.clone(), mode).unwrap();
    track_flush(&store, &runtime);
    remember_feed(runtime.feed_handle());
    let session = last_published();
    (runtime, session)
}

/// Starts a Live Session whose Session is `session`, as built, with no recovery: its log is
/// created by the first commit, with `Created` carrying `session`. Its work is this build's, so it
/// records a Mode.
pub(crate) fn start_runtime_with_session(store: SessionStore, mut session: Session) -> LiveSession {
    apply_certain_decider(&mut session, |s| s.record_mode("code"));
    let runtime = LiveSession::start_with_session(store.clone(), session);
    track_flush(&store, &runtime);
    remember_feed(runtime.feed_handle());
    runtime
}

pub(crate) fn start_runtime_with_settings(
    store: SessionStore,
    mode: StartupSessionMode,
    settings: CallSettings,
) -> (LiveSession, Session) {
    let (runtime, mut session) = start_runtime(store, mode);
    apply_settings(&mut session, settings);
    (runtime, session)
}

pub(crate) fn mode_registry() -> PromptModeRegistry {
    PromptModeRegistry::with_configured(vec![
        PromptMode::new("code", "Code", "code system").unwrap(),
        PromptMode::new("plan", "Plan", "plan system").unwrap(),
    ])
}

pub(crate) async fn wait_for_snapshot(
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let baseline = error_baseline();
    wait_for_published(timeout_ms, |session| {
        assert_no_new_error(&baseline, session);
        predicate(session)
    })
    .await
}
