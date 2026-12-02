use super::*;
use miso::agent::types::apply_settings;

/// Log barriers by store, so a test can wait for the background log writer without holding the
/// `LiveSession` that the loop owns.
static FLUSHERS: Mutex<Vec<(PathBuf, FlushHandle)>> = Mutex::new(Vec::new());

thread_local! {
    /// The view of the Live Session most recently started on this test's thread. Tests that wait
    /// on published state (errors, the mode) read it without threading a view through.
    static LAST_VIEW: std::cell::RefCell<Option<SessionView>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// The Session the last `next_snapshot` (or the start of the Live Session) saw.
    pub(super) static SEEN_SESSION: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn remember_view(view: &SessionView) {
    SEEN_SESSION.with(|seen| *seen.borrow_mut() = Some(view.observe()));
    LAST_VIEW.with(|last| *last.borrow_mut() = Some(view.clone()));
}

/// The UI going away: drops the view tests hold, so the Agent sees nothing watching.
pub(crate) fn drop_view() {
    LAST_VIEW.with(|last| *last.borrow_mut() = None);
}

/// The error the Agent had published when a wait began. The root records errors in its live
/// state instead of sending them, so a wait fails on any error that differs from this one.
pub(super) fn error_baseline() -> Option<Arc<AgentError>> {
    LAST_VIEW.with(|last| {
        last.borrow()
            .as_ref()
            .and_then(|view| view.observe().live().error().cloned())
    })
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
    last_view().observe()
}

/// A Cancel naming the latest turn of the Session most recently published.
pub(crate) fn cancel_current() -> Action {
    Action::Cancel {
        turn_id: last_published().current_turn_id(),
    }
}

pub(super) fn last_view() -> SessionView {
    LAST_VIEW
        .with(|last| last.borrow().clone())
        .expect("a Live Session was started on this thread")
}

/// Waits until a published Session satisfies `pred` and returns it.
pub(crate) async fn wait_for_published(
    timeout_ms: u64,
    mut pred: impl FnMut(&Session) -> bool,
) -> Session {
    let mut view = last_view();
    let mut found = None;
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    let matched = tokio::time::timeout_at(
        deadline,
        view.wait_for(|session| {
            let matched = pred(session);
            if matched {
                found = Some(session.clone());
            }
            matched
        }),
    )
    .await
    .expect("Timed out waiting for the expected published Session");
    assert!(matched, "the Live Session ended before the expected state");
    found.expect("a published Session matched")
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
    let (runtime, view) = LiveSession::start_mode(store.clone(), mode).unwrap();
    track_flush(&store, &runtime);
    remember_view(&view);
    (runtime, view.observe())
}

/// Starts a Live Session whose Session is `session`, as built, with no recovery: its log is
/// created by the first commit, with `Created` carrying `session`.
pub(crate) fn start_runtime_with_session(store: SessionStore, session: Session) -> LiveSession {
    let (runtime, view) = LiveSession::start_with_session(store.clone(), session);
    track_flush(&store, &runtime);
    remember_view(&view);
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
