use crate::agent::types::{CallSettings, RunOutcome, Session, SessionKind, TurnId};
use crate::config::{Config, ModelId};
use crate::session_store::{SessionRecord, SessionStore, SessionStoreError};
use chrono::{DateTime, Utc};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSessionMode {
    New,
    Continue,
    Resume(Uuid),
}

#[derive(Debug, Clone)]
pub struct SessionRuntime {
    store: SessionStore,
    active_record: Option<ActiveRecord>,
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
pub enum SessionRuntimeError {
    #[error("failed to access session store: {0}")]
    Store(#[from] SessionStoreError),
    #[error("no stored session found for project {project_key}")]
    NoStoredSessionForProject { project_key: String },
}

/// The Model ID a root Session was last persisted with; `None` for a new Session or a record
/// saved before Model IDs were stored.
pub fn stored_model(session: &Session) -> Option<&ModelId> {
    match session.kind() {
        SessionKind::Root { model, .. } => model.as_ref(),
        SessionKind::Delegated(_) => None,
    }
}

/// Applies the stored Model ID over `config`: a stored ID wins, otherwise the config is kept.
pub fn overlay_session_model(config: &Config, session: &Session) -> Config {
    let mut config = config.clone();
    if let Some(model) = stored_model(session) {
        config.model = model.clone();
    }
    config
}

impl SessionRuntime {
    pub fn start(
        store: SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(Self, Session), SessionRuntimeError> {
        let record =
            match mode {
                StartupSessionMode::New => {
                    return Ok((
                        Self {
                            store,
                            active_record: None,
                        },
                        Session::default(),
                    ));
                }
                StartupSessionMode::Continue => store.latest()?.ok_or_else(|| {
                    SessionRuntimeError::NoStoredSessionForProject {
                        project_key: store.project_key().to_string(),
                    }
                })?,
                StartupSessionMode::Resume(session_id) => store.read(session_id)?,
            };
        ensure_root(&record.session)?;
        start_from_record(store, record)
    }

    pub fn persist(&mut self, session: &Session) -> Result<(), SessionRuntimeError> {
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

    /// Whether this runtime has written, or resumed from, a session record.
    pub(crate) fn has_record(&self) -> bool {
        self.active_record.is_some()
    }

    pub fn begin_new_session(&mut self, settings: CallSettings) -> Session {
        self.active_record = None;
        Session::with_settings(settings)
    }

    pub(crate) fn acknowledge_restorations(
        &mut self,
        session: &mut Session,
        session_id: Uuid,
        turn_ids: &[TurnId],
    ) -> Result<(), SessionRuntimeError> {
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
    ) -> Result<Vec<SessionRecord>, SessionRuntimeError> {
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
) -> Result<(SessionRuntime, Session), SessionRuntimeError> {
    ensure_root(&record.session)?;
    let mut recovery = recover_startup_session(record.session.clone());
    let runtime = SessionRuntime {
        store,
        active_record: Some(ActiveRecord::from_record(&record)),
    };
    for child in runtime.recover_children(record.id())? {
        recovery.session.import_child_result(&child.session);
    }
    if recovery.session != record.session {
        runtime
            .store
            .checkpoint_recovery(&record, recovery.session.clone())?;
    }
    Ok((runtime, recovery.session))
}

fn ensure_root(session: &Session) -> Result<(), SessionRuntimeError> {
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
