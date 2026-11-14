use crate::agent::types::{CallSettings, RunOutcome, Session, SessionKind, TurnId};
use crate::config::{Config, ModelId};
use crate::identity::Same;
use crate::project::SessionOrigin;
use crate::session_store::{SessionRecord, SessionStore, SessionStoreError};
use chrono::{DateTime, Utc};
pub use saver::FlushHandle;
use saver::{Saved, Saver};
use std::path::PathBuf;
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

mod saver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSessionMode {
    New,
    Continue,
    Resume(Uuid),
}

pub struct LiveSession {
    store: SessionStore,
    session: Session,
    published: watch::Sender<Session>,
    saver: Saver,
}

impl std::fmt::Debug for LiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSession")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// Read-only access to the Session a `LiveSession` publishes. Held by the UI.
#[derive(Debug, Clone)]
pub struct SessionView(watch::Receiver<Session>);

impl SessionView {
    /// The latest published Session. An O(1) clone.
    pub fn observe(&self) -> Session {
        self.0.borrow().clone()
    }

    /// Resolves once a published Session satisfies `pred` (true), or once the `LiveSession`
    /// is gone without one doing so (false).
    pub async fn wait_for(&mut self, pred: impl FnMut(&Session) -> bool) -> bool {
        self.0.wait_for(pred).await.is_ok()
    }

    /// True once the owning `LiveSession` is gone.
    pub fn is_closed(&self) -> bool {
        self.0.has_changed().is_err()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionRecovery {
    session: Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActiveRecord {
    created_at: DateTime<Utc>,
    branch: Option<String>,
}

#[derive(Debug, Error)]
pub enum LiveSessionError {
    #[error("failed to access session store: {0}")]
    Store(#[from] SessionStoreError),
    #[error("no stored session found for workspace root {}", workspace_root.display())]
    NoStoredSessionForWorkspaceRoot { workspace_root: PathBuf },
}

/// What a startup resolved to, read from the record once: the Session to open and the Model ID
/// the Session was last saved with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupTarget {
    /// `None` for a new Session or a record saved before Model IDs were stored.
    pub model: Option<ModelId>,
    pub session: StartupSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSession {
    New,
    Stored(Uuid),
}

impl LiveSession {
    /// Resolves what `mode` asks for. Continue becomes the latest Session of the handle's
    /// Workspace Root. Also returns the origin the Live Session keeps: the store's for a new
    /// Session, else the stored record's (a v4 record takes the handle's), so a Session resumed
    /// from another directory keeps where it began.
    pub fn validate_startup(
        store: &SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(SessionOrigin, StartupTarget), LiveSessionError> {
        let record = match mode {
            StartupSessionMode::New => {
                return Ok((
                    store.origin().clone(),
                    StartupTarget {
                        model: None,
                        session: StartupSession::New,
                    },
                ));
            }
            StartupSessionMode::Continue => store.latest()?.ok_or_else(|| {
                LiveSessionError::NoStoredSessionForWorkspaceRoot {
                    workspace_root: store.origin().workspace_root().to_path_buf(),
                }
            })?,
            StartupSessionMode::Resume(session_id) => store.read(session_id)?,
        };
        ensure_root(&record.session)?;
        Ok((
            record.origin.clone(),
            StartupTarget {
                model: stored_model(&record.session).cloned(),
                session: StartupSession::Stored(record.id()),
            },
        ))
    }

    /// Test support: `validate_startup` then `start`, for callers that hold a mode rather than
    /// a target. The store's origin is used as given.
    #[doc(hidden)]
    pub fn start_mode(
        store: SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        let (_origin, target) = Self::validate_startup(&store, mode)?;
        Self::start(store, target.session)
    }

    /// Starts the Live Session `session` names, loading a stored Session by id. The store's
    /// origin is the one every write stamps, including after `/new`.
    pub fn start(
        store: SessionStore,
        session: StartupSession,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        match session {
            StartupSession::New => Ok(Self::with_session(store, None, Session::default())),
            StartupSession::Stored(session_id) => {
                let record = store.read(session_id)?;
                start_from_record(store, record)
            }
        }
    }

    /// Starts a child's Live Session and writes its first record before returning.
    pub fn start_child(
        store: SessionStore,
        session: Session,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        Self::start_child_with(store, session, |saved, first| saved.write(first))
    }

    /// `start_child` with the first write injectable, so a test can heal a transient fault
    /// between the failed write and the drop of the half-built Live Session.
    fn start_child_with(
        store: SessionStore,
        session: Session,
        first_write: impl FnOnce(&mut Saved, &Session) -> Result<(), SessionStoreError>,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        let (live, view) = Self::with_session(store, None, session);
        let first = live.session.clone();
        let mut saved = live.saver.lock();
        if let Err(error) = first_write(&mut saved, &first) {
            // The spawn fails, so Drop must not retry the write and leave a record behind.
            saved.mark_saved(&first);
            drop(saved);
            return Err(error.into());
        }
        drop(saved);
        Ok((live, view))
    }

    fn with_session(
        store: SessionStore,
        active_record: Option<ActiveRecord>,
        session: Session,
    ) -> (Self, SessionView) {
        let (published, receiver) = watch::channel(session.clone());
        let saver = Saver::start(store.clone(), active_record, &session);
        (
            Self {
                store,
                session,
                published,
                saver,
            },
            SessionView(receiver),
        )
    }

    /// The latest published Session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Mutates the Session and publishes it only if the closure changed it; a closure that
    /// changes nothing publishes nothing and wakes neither the UI nor the saver.
    pub fn update<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R {
        let before = self.session.clone();
        let result = f(&mut self.session);
        if !before.same(&self.session) {
            self.published.send_replace(self.session.clone());
            self.saver.notify(&self.session);
        }
        debug_assert!(!before.same(&self.session) || before == self.session);
        result
    }

    /// Publishes a Session the loop holds itself, keeping this Live Session's live state.
    pub(crate) fn publish(&mut self, session: &Session) {
        let live = self.session.live().clone();
        self.update(|current| {
            *current = session.clone();
            *current.live_mut() = live;
        });
    }

    /// Resolves when every UI-held `SessionView` has been dropped.
    pub async fn closed(&self) {
        self.published.closed().await;
    }

    pub fn begin_new_session(&mut self, settings: CallSettings) -> Session {
        let fresh = Session::with_settings(settings);
        {
            let mut saved = self.saver.lock();
            saved.write_latest();
            saved.reset_record();
            // Feed the fresh Session before releasing the lock: a saver wake in the gap before
            // `publish` would otherwise see the old Session with no record and rewrite it.
            self.saver.notify(&fresh);
        }
        #[cfg(test)]
        self.saver.run_clear_gap();
        self.session.live_mut().reset_for_new_session();
        self.publish(&fresh);
        self.session.clone()
    }

    /// Drops the acknowledged restorations from the Session they belong to. The live Session
    /// goes through `update`; the UI may acknowledge a batch after `/clear`, in which case the
    /// stored record of the earlier Session is rewritten without them.
    pub(crate) fn acknowledge_restorations(
        &mut self,
        session_id: Uuid,
        turn_ids: &[TurnId],
    ) -> Result<(), LiveSessionError> {
        if self.session.id() == session_id {
            self.update(|current| current.acknowledge_restorations(turn_ids));
        } else {
            let record = match self.store.read(session_id) {
                Ok(record) => record,
                // Acknowledged before and removed with its last restoration: nothing left to do.
                Err(SessionStoreError::NotFound { .. }) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            if record
                .session
                .pending_restorations()
                .iter()
                .any(|turn| turn_ids.contains(&turn.turn_id))
            {
                let mut acknowledged = record.session.clone();
                acknowledged.acknowledge_restorations(turn_ids);
                // A turnless root is never resumable: once nothing is left to restore, as in
                // the saver's own `write_latest`, its record goes.
                if acknowledged.is_root_without_turns()
                    && acknowledged.pending_restorations().is_empty()
                {
                    self.store.remove(session_id)?;
                } else {
                    self.store.checkpoint_recovery(&record, acknowledged)?;
                }
            }
        }
        Ok(())
    }

    /// Test support: waits until the latest published durable state is on disk.
    #[doc(hidden)]
    pub async fn flush(&self) {
        self.flush_handle().flush().await;
    }

    /// Test support: a barrier that outlives moving this `LiveSession` into a loop. It is not a
    /// `SessionView`, so holding one never keeps `closed()` from resolving.
    #[doc(hidden)]
    pub fn flush_handle(&self) -> FlushHandle {
        self.saver.flush_handle()
    }

    #[cfg(test)]
    fn write_count(&self) -> u64 {
        self.saver.lock().writes()
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
    }
}

impl Drop for LiveSession {
    /// Stops the saver, then saves the last published Session if it differs from what is on
    /// disk. Runs on shutdown, close and panic unwinding. A panic inside an `update` closure never
    /// publishes; a closure that returns `Err` still publishes the valid steps it already applied.
    fn drop(&mut self) {
        self.saver.abort();
        // The latest published Session, not the working copy (see above).
        self.saver.lock().write_latest();
    }
}

fn start_from_record(
    store: SessionStore,
    record: SessionRecord,
) -> Result<(LiveSession, SessionView), LiveSessionError> {
    ensure_root(&record.session)?;
    let mut recovery = recover_startup_session(record.session.clone());
    // Finish recovery before a LiveSession exists: a failure here must not leave one behind
    // whose Drop rewrites a partially recovered record.
    for child in recover_children_in(&store, record.id())? {
        recovery.session.import_child_result(&child.session);
    }
    if recovery.session != record.session {
        store.checkpoint_recovery(&record, recovery.session.clone())?;
    }
    let (live, view) = LiveSession::with_session(
        store,
        Some(ActiveRecord::from_record(&record)),
        recovery.session.clone(),
    );
    // Startup state is not a change. What is on disk now is the recovered Session, so the
    // saver has nothing to write yet.
    live.saver.lock().mark_saved(&recovery.session);
    Ok((live, view))
}

fn recover_children_in(
    store: &SessionStore,
    parent_id: Uuid,
) -> Result<Vec<SessionRecord>, LiveSessionError> {
    let mut children = store.children(parent_id)?;
    for record in &mut children {
        if record
            .session
            .delegation()
            .is_some_and(|metadata| !metadata.is_settled())
        {
            let mut recovered = record.session.clone();
            recovered.recover_open_tool_response_turns();
            let incomplete_response = recovered
                .turns()
                .iter()
                .rev()
                .find_map(|turn| {
                    turn.as_assistant()
                        .map(|assistant| assistant.response_text())
                })
                .unwrap_or_default();
            recovered
                .settle_delegation(RunOutcome::Interrupted {
                    incomplete_response,
                })
                .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
            store.checkpoint_recovery(record, recovered.clone())?;
            record.session = recovered;
        }
    }
    Ok(children)
}

/// The Model ID a root Session was last saved with; `None` for a new Session or a record saved
/// before Model IDs were stored.
pub fn stored_model(session: &Session) -> Option<&ModelId> {
    match session.kind() {
        SessionKind::Root { model, .. } => model.as_ref(),
        SessionKind::Delegated(_) => None,
    }
}

/// Applies a stored Model ID over `config`: a stored ID wins, otherwise the config is kept.
pub fn overlay_session_model(mut config: Config, stored: Option<&ModelId>) -> Config {
    if let Some(model) = stored.filter(|model| **model != config.model) {
        tracing::info!(from = %config.model, to = %model, "using the stored Model ID over the configured one");
        config.model = model.clone();
    }
    config
}

fn ensure_root(session: &Session) -> Result<(), LiveSessionError> {
    match session.kind() {
        SessionKind::Root { .. } => Ok(()),
        SessionKind::Delegated(_) => Err(SessionStoreError::Validation(
            "child Sessions are inspection-only and cannot be resumed or activated".into(),
        )
        .into()),
    }
}

impl ActiveRecord {
    fn from_record(record: &SessionRecord) -> Self {
        Self {
            created_at: record.created_at,
            branch: record.branch.clone(),
        }
    }
}

fn recover_startup_session(mut session: Session) -> SessionRecovery {
    session.revert_child_results();
    session.recover_submitting_user_turns();
    let _ = session.recover_open_tool_response_turns();
    session.recover_materializing_user_turns();
    SessionRecovery { session }
}

#[cfg(test)]
mod tests;

/// Test support: appends one settled user turn.
#[cfg(test)]
pub(crate) fn add_turn(session: &mut Session, text: &str) {
    let id = session
        .create_pending_user_turn(crate::agent::types::UserMessage::new(text))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    let selected = session.select_ready_user_turns();
    session.mark_submitting_user_turns_done(&selected).unwrap();
}

#[cfg(test)]
mod flush_tests {
    use super::*;
    use crate::project::Project;

    fn live() -> (tempfile::TempDir, LiveSession) {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        (dir, live)
    }

    #[tokio::test]
    async fn flush_returns_only_after_the_latest_durable_state_is_on_disk() {
        let (_dir, mut live) = live();
        let id = live.session().id();
        for index in 0..5 {
            live.update(|session| add_turn(session, &format!("turn {index}")));
            live.flush().await;
            assert_eq!(
                live.store().read(id).unwrap().session.turns().len(),
                index + 1
            );
        }
    }

    #[tokio::test]
    async fn a_flush_handle_flushes_after_the_live_session_moved_to_another_task() {
        let (_dir, mut live) = live();
        let id = live.session().id();
        let store = live.store().clone();
        let handle = live.flush_handle();
        tokio::spawn(async move {
            live.update(|session| add_turn(session, "moved"));
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        handle.flush().await;
        assert_eq!(store.read(id).unwrap().session.turns().len(), 1);
    }
}
