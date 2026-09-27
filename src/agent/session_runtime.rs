use crate::agent::types::{CallSettings, RunOutcome, Session, Turn, TurnId, TurnStatus};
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

#[derive(Debug, Clone)]
pub(crate) struct PreparedSessionRecovery {
    record: SessionRecord,
    recovery: SessionRecovery,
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

impl SessionRuntime {
    pub fn validate_startup(
        store: &SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(), SessionRuntimeError> {
        match mode {
            StartupSessionMode::New => Ok(()),
            StartupSessionMode::Continue => {
                store
                    .latest()?
                    .ok_or_else(|| SessionRuntimeError::NoStoredSessionForProject {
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
    ) -> Result<(Self, Session), SessionRuntimeError> {
        Self::validate_startup(&store, mode)?;

        match mode {
            StartupSessionMode::New => Ok((
                Self {
                    store,
                    active_record: None,
                },
                Session::default(),
            )),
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

    pub fn persist(&mut self, session: &Session) -> Result<(), SessionRuntimeError> {
        let now = Utc::now();
        let active_record = self.active_record.get_or_insert_with(|| ActiveRecord {
            created_at: now,
            branch: self.store.project_branch().map(str::to_string),
        });
        let durable_session = durable_session(session);
        self.store.write(&SessionRecord {
            id: durable_session.id(),
            branch: active_record.branch.clone(),
            created_at: active_record.created_at,
            updated_at: now,
            session: durable_session,
        })?;
        Ok(())
    }

    pub fn begin_new_session(&mut self, settings: CallSettings) -> Session {
        self.active_record = None;
        Session::with_settings(settings)
    }

    pub(crate) fn prepare_switch(
        &self,
        session_id: Uuid,
    ) -> Result<PreparedSessionRecovery, SessionRuntimeError> {
        let record = self.store.read(session_id)?;
        ensure_root(&record.session)?;
        let recovery = recover_startup_session(record.session.clone());
        Ok(PreparedSessionRecovery { record, recovery })
    }

    pub(crate) fn activate_switch(
        &mut self,
        prepared: PreparedSessionRecovery,
    ) -> Result<Session, SessionRuntimeError> {
        let PreparedSessionRecovery {
            record,
            mut recovery,
        } = prepared;
        ensure_root(&record.session)?;
        for child in self.recover_children(record.id)? {
            recovery.session.import_child_result(&child.session);
        }
        if recovery.session != record.session {
            self.store
                .checkpoint_recovery(&record, recovery.session.clone())?;
        }
        self.active_record = Some(ActiveRecord::from_record(&record));
        Ok(recovery.session)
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
            // The UI may acknowledge a batch after a Session Switch command.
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
                .is_some_and(|metadata| metadata.outcome.is_none())
            {
                let mut recovered = record.session.clone();
                recovered.recover_open_tool_response_turns();
                let incomplete_response = recovered
                    .turns()
                    .iter()
                    .rev()
                    .find_map(|turn| match turn {
                        Turn::Assistant(assistant) => Some(assistant.response_text()),
                        _ => None,
                    })
                    .unwrap_or_default();
                if let Some(metadata) = recovered.delegation_mut() {
                    metadata.outcome = Some(RunOutcome::Interrupted {
                        incomplete_response,
                    });
                }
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
    for child in runtime.recover_children(record.id)? {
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
    if session.delegation().is_some() {
        return Err(SessionStoreError::Validation(
            "child Sessions are inspection-only and cannot be resumed or activated".into(),
        )
        .into());
    }
    Ok(())
}

impl ActiveRecord {
    fn from_record(record: &SessionRecord) -> Self {
        Self {
            created_at: record.created_at,
            branch: record.branch.clone(),
        }
    }
}

fn durable_session(session: &Session) -> Session {
    let mut durable = session.clone();
    durable.turns.retain_mut(|turn| {
        let Turn::Assistant(assistant) = turn else {
            return true;
        };
        if assistant.status() != TurnStatus::Streaming {
            return true;
        }

        assistant
            .items
            .retain(|item| matches!(item, crate::agent::types::Item::Tool(_)));
        !assistant.items.is_empty()
    });
    durable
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
