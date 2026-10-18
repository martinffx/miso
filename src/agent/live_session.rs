use crate::agent::types::{CallSettings, RunOutcome, Session, SessionKind, TurnId};
use crate::session_store::{SessionRecord, SessionStore, SessionStoreError};
use chrono::{DateTime, Utc};
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSessionMode {
    New,
    Continue,
    Resume(Uuid),
}

#[derive(Debug, Clone)]
pub struct LiveSession {
    store: SessionStore,
    active_record: Option<ActiveRecord>,
    session: Session,
    published: watch::Sender<Session>,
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
struct ActiveRecord {
    created_at: DateTime<Utc>,
    branch: Option<String>,
}

#[derive(Debug, Error)]
pub enum LiveSessionError {
    #[error("failed to access session store: {0}")]
    Store(#[from] SessionStoreError),
    #[error("no stored session found for project {project_key}")]
    NoStoredSessionForProject { project_key: String },
}

impl LiveSession {
    pub fn validate_startup(
        store: &SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(), LiveSessionError> {
        match mode {
            StartupSessionMode::New => Ok(()),
            StartupSessionMode::Continue => {
                store
                    .latest()?
                    .ok_or_else(|| LiveSessionError::NoStoredSessionForProject {
                        project_key: store.project_key().to_string(),
                    })?;
                Ok(())
            }
            StartupSessionMode::Resume(session_id) => {
                ensure_root(&store.read(session_id)?.session)?;
                Ok(())
            }
        }
    }

    pub fn start(
        store: SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        Self::validate_startup(&store, mode)?;

        match mode {
            StartupSessionMode::New => Ok(Self::with_session(store, None, Session::default())),
            StartupSessionMode::Continue => {
                let record = store
                    .latest()?
                    .expect("validated startup mode guarantees latest session exists");
                start_from_record(store, record)
            }
            StartupSessionMode::Resume(session_id) => {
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
        let (mut live, view) = Self::with_session(store, None, session);
        let first = live.session.clone();
        live.persist(&first)?;
        Ok((live, view))
    }

    fn with_session(
        store: SessionStore,
        active_record: Option<ActiveRecord>,
        session: Session,
    ) -> (Self, SessionView) {
        let (published, receiver) = watch::channel(session.clone());
        (
            Self {
                store,
                active_record,
                session,
                published,
            },
            SessionView(receiver),
        )
    }

    /// The latest published Session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Mutates the Session, then publishes it with a bumped `live.revision`.
    pub fn update<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R {
        let result = f(&mut self.session);
        self.session.live_mut().bump_revision();
        self.published.send_replace(self.session.clone());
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

    pub fn persist(&mut self, session: &Session) -> Result<(), LiveSessionError> {
        let now = Utc::now();
        let active_record = self.active_record.get_or_insert_with(|| ActiveRecord {
            created_at: now,
            branch: self.store.project_branch().map(str::to_string),
        });
        self.store.write(&SessionRecord::new(
            active_record.branch.clone(),
            active_record.created_at,
            now,
            session.durable_snapshot(),
        ))?;
        Ok(())
    }

    pub fn begin_new_session(&mut self, settings: CallSettings) -> Session {
        self.active_record = None;
        let fresh = Session::with_settings(settings);
        self.publish(&fresh);
        self.session.clone()
    }

    pub(crate) fn acknowledge_restorations(
        &mut self,
        session: &mut Session,
        session_id: Uuid,
        turn_ids: &[TurnId],
    ) -> Result<(), LiveSessionError> {
        if session.id() == session_id {
            let mut acknowledged = session.clone();
            acknowledged.acknowledge_restorations(turn_ids);
            if acknowledged != *session {
                self.persist(&acknowledged)?;
                *session = acknowledged;
            }
        } else {
            // The UI may acknowledge a batch after a NewSession (`/clear`) command.
            let record = self.store.read(session_id)?;
            let mut acknowledged = record.session.clone();
            acknowledged.acknowledge_restorations(turn_ids);
            if acknowledged != record.session {
                self.store.checkpoint_recovery(&record, acknowledged)?;
            }
        }
        Ok(())
    }

    /// Settle stored children when their root is activated after all live runners have drained.
    /// Inspection must use `SessionStore::children` instead.
    pub fn recover_children(
        &self,
        parent_id: Uuid,
    ) -> Result<Vec<SessionRecord>, LiveSessionError> {
        let mut children = self.store.children(parent_id)?;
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
                self.store.checkpoint_recovery(record, recovered.clone())?;
                record.session = recovered;
            }
        }
        Ok(children)
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
    }
}

fn start_from_record(
    store: SessionStore,
    record: SessionRecord,
) -> Result<(LiveSession, SessionView), LiveSessionError> {
    ensure_root(&record.session)?;
    let mut recovery = recover_startup_session(record.session.clone());
    let (mut runtime, view) = LiveSession::with_session(
        store,
        Some(ActiveRecord::from_record(&record)),
        recovery.session.clone(),
    );
    for child in runtime.recover_children(record.id())? {
        recovery.session.import_child_result(&child.session);
    }
    if recovery.session != record.session {
        runtime
            .store
            .checkpoint_recovery(&record, recovery.session.clone())?;
    }
    // Startup state is not a change: replace the initial value without bumping the revision.
    runtime.session = recovery.session.clone();
    runtime.published.send_replace(recovery.session);
    Ok((runtime, view))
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
