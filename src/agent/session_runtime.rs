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
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, RestoredUserTurn, ToolItem, ToolItemStatus, UserMessage,
        UserTurnStatus,
    };
    use crate::project::Project;
    use chrono::Duration;
    use std::path::Path;

    fn project() -> Project {
        Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
    }

    fn finalized_session(text: &str) -> Session {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new(text));
        let _ = session.mark_user_turn_ready(turn_id);
        let turn_ids = session.select_ready_user_turns();
        let _ = session.mark_submitting_user_turns_done(&turn_ids);
        session.start_assistant_turn();
        session.append_response_text("done");
        session.finalize_assistant_turn().unwrap();
        session
    }

    fn awaiting_tool_response_session() -> (Session, crate::agent::types::ItemId) {
        let mut session = finalized_session("first");
        let tool_id = Uuid::new_v4();
        session.turns.push(Turn::Assistant(AssistantTurn {
            attribution: None,
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            ended_at: None,
            items: vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "approval".to_string(),
                status: ToolItemStatus::Pending,
                input: "Need approval?".to_string(),
                output: None,
            })],
            status: TurnStatus::AwaitingToolResponse,
        }));
        (session, tool_id)
    }

    fn submitting_session(text: &str) -> Session {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new(text));
        let _ = session.mark_user_turn_ready(turn_id);
        let _ = session.select_ready_user_turns();
        session
    }

    fn submitting_with_pending_session(submitting_text: &str, pending_text: &str) -> Session {
        let mut session = Session::default();
        let submitting = session.create_pending_user_turn(UserMessage::new(submitting_text));
        let _ = session.mark_user_turn_ready(submitting);
        let _ = session.select_ready_user_turns();
        let pending = session.create_pending_user_turn(UserMessage::new(pending_text));
        assert_ne!(submitting, pending);
        session
    }

    fn record_for(session: Session, updated_at: DateTime<Utc>) -> SessionRecord {
        SessionRecord {
            id: session.id(),
            branch: Some("main".to_string()),
            created_at: updated_at - Duration::seconds(5),
            updated_at,
            session,
        }
    }

    fn delegated(mut session: Session, parent: Uuid) -> Session {
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        session.delegation = Some(Box::new(DelegationMetadata {
            delegating_session_id: parent,
            spawn_tool_call_id: "spawn-1".into(),
            definition: "general".into(),
            color: None,
            assignment: DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            label: "Inspection".into(),
            outcome: None,
        }));
        session
    }

    #[test]
    fn child_inspection_is_allowed_but_continue_uses_legacy_root() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let root = record_for(finalized_session("root"), Utc::now());
        let child = record_for(
            delegated(finalized_session("child"), root.id),
            Utc::now() + Duration::seconds(10),
        );
        store.write(&root).unwrap();
        store.write(&child).unwrap();
        assert_eq!(store.read_child(root.id, child.id).unwrap(), child);
        assert_eq!(store.latest().unwrap(), Some(root.clone()));
        let (_, continued) = SessionRuntime::start(store, StartupSessionMode::Continue).unwrap();
        assert_eq!(continued.id(), root.id);
    }

    #[test]
    fn child_resume_and_switch_are_rejected_without_rewriting_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let parent = Uuid::new_v4();
        let child = record_for(delegated(finalized_session("child"), parent), Utc::now());
        store.write(&child).unwrap();
        assert!(
            SessionRuntime::validate_startup(&store, StartupSessionMode::Resume(child.id)).is_err()
        );
        assert!(
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(child.id)).is_err()
        );
        let (mut runtime, _) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        assert!(runtime.prepare_switch(child.id).is_err());
        let prepared = PreparedSessionRecovery {
            record: child.clone(),
            recovery: SessionRecovery {
                session: child.session.clone(),
            },
        };
        assert!(runtime.activate_switch(prepared).is_err());
        assert_eq!(store.read_child(parent, child.id).unwrap(), child);
    }

    #[test]
    fn child_recovery_preserves_history_and_terminal_outcomes_without_restarting() {
        use crate::agent::types::RunOutcome;
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let root = record_for(finalized_session("root"), Utc::now());
        let (unfinished, tool_id) = awaiting_tool_response_session();
        let unfinished = record_for(delegated(unfinished, root.id), Utc::now());
        let committed_turns = unfinished.session.turns()[..2].to_vec();
        let mut terminal = record_for(
            delegated(finalized_session("finished"), root.id),
            Utc::now(),
        );
        terminal.session.delegation_mut().unwrap().outcome = Some(RunOutcome::Completed {
            response: "done".into(),
        });
        for record in [&root, &unfinished, &terminal] {
            store.write(record).unwrap();
        }
        let (_, resumed) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(root.id)).unwrap();
        let recovered = store.read_child(root.id, unfinished.id).unwrap();
        assert!(matches!(
            recovered.session.delegation().unwrap().outcome,
            Some(RunOutcome::Interrupted { .. })
        ));
        assert_eq!(recovered.session.turns()[..2], committed_turns);
        assert_eq!(
            recovered.session.tool_item_status(tool_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert_eq!(store.read_child(root.id, terminal.id).unwrap(), terminal);
        assert_eq!(
            &resumed.turns()[..root.session.turns().len()],
            root.session.turns()
        );
        assert_eq!(resumed.turns().len(), root.session.turns().len() + 2);
        let bytes = std::fs::read(store.child_session_path(root.id, unfinished.id)).unwrap();
        SessionRuntime::start(store.clone(), StartupSessionMode::Resume(root.id)).unwrap();
        assert_eq!(
            std::fs::read(store.child_session_path(root.id, unfinished.id)).unwrap(),
            bytes
        );
    }

    #[test]
    fn fresh_child_checkpoint_needs_no_human_turn_and_lookup_is_parent_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let parent = Uuid::new_v4();
        let (mut runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let child = delegated(session, parent);
        runtime.persist(&child).unwrap();
        let other_parent = Uuid::new_v4();
        let other = record_for(delegated(Session::new(), other_parent), Utc::now());
        store.write(&other).unwrap();
        assert_eq!(
            store
                .children(parent)
                .unwrap()
                .into_iter()
                .map(|record| record.session)
                .collect::<Vec<_>>(),
            vec![child.clone()]
        );
        assert!(store.roots().unwrap().is_empty());
        assert_eq!(store.latest().unwrap(), None);
        assert!(SessionRuntime::start(store.clone(), StartupSessionMode::Continue).is_err());
        let recovered = runtime.recover_children(parent).unwrap();
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].session.turns().is_empty());
        assert!(recovered[0].session.delegation().unwrap().outcome.is_some());
        assert_eq!(store.read_child(other_parent, other.id).unwrap(), other);
        assert_eq!(
            recovered[0].session.delegation().unwrap().assignment,
            child.delegation().unwrap().assignment
        );
    }

    #[test]
    fn child_checkpoint_keeps_terminal_response_and_discards_uncommitted_streaming_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let parent = Uuid::new_v4();
        let (mut runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let mut child = delegated(session, parent);
        child.start_assistant_turn();
        child.append_response_text("uncommitted");
        runtime.persist(&child).unwrap();
        assert!(
            store
                .read_child(parent, child.id())
                .unwrap()
                .session
                .turns()
                .is_empty()
        );
        child.interrupt_assistant_turn();
        child.delegation_mut().unwrap().outcome = Some(RunOutcome::Failed {
            error: "connection lost".into(),
            incomplete_response: "uncommitted".into(),
        });
        runtime.persist(&child).unwrap();
        assert_eq!(store.read_child(parent, child.id()).unwrap().session, child);
        assert_eq!(runtime.recover_children(parent).unwrap()[0].session, child);
    }

    #[test]
    fn startup_reconciles_child_outcomes_and_deduplicates_after_restart() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().to_path_buf(), project());
        let parent = record_for(finalized_session("launch"), Utc::now());
        let mut child = record_for(delegated(Session::new(), parent.id), Utc::now());
        child.session.delegation_mut().unwrap().outcome = Some(RunOutcome::Completed {
            response: "child answer".into(),
        });
        store.write(&parent).unwrap();
        store.write(&child).unwrap();
        for _ in 0..2 {
            let (_, recovered) =
                SessionRuntime::start(store.clone(), StartupSessionMode::Resume(parent.id))
                    .unwrap();
            let imported: Vec<_> = recovered
                .turns()
                .iter()
                .filter_map(|t| match t {
                    Turn::Assistant(t) => t.attribution(),
                    _ => None,
                })
                .collect();
            assert_eq!(imported.len(), 1);
            assert_eq!(imported[0].child_session_id, child.id);
            assert_eq!(
                imported[0].delivery,
                crate::agent::types::ResultDeliveryState::Pending
            );
        }
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(parent.id)).unwrap();
        session.select_child_results(true);
        runtime.persist(&session).unwrap();
        let (mut runtime, mut recovered) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(parent.id)).unwrap();
        assert!(recovered.has_pending_child_results());
        assert!(!recovered.has_submitting_child_results());
        recovered.select_child_results(true);
        recovered.accept_child_results();
        runtime.persist(&recovered).unwrap();
        let (_, accepted) =
            SessionRuntime::start(store, StartupSessionMode::Resume(parent.id)).unwrap();
        assert!(!accepted.has_pending_child_results());
        assert_eq!(accepted.turns(), recovered.turns());
    }

    #[test]
    fn resume_and_switch_tolerate_a_corrupt_sibling_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let root = record_for(finalized_session("root"), Utc::now());
        let child = record_for(delegated(Session::new(), root.id), Utc::now());
        store.write(&root).unwrap();
        store.write(&child).unwrap();
        std::fs::write(store.session_path(Uuid::new_v4()), "{not-json").unwrap();

        // Resume succeeds and still recovers the valid child despite the corrupt sibling.
        let (mut runtime, resumed) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(root.id)).unwrap();
        assert_eq!(resumed.id(), root.id);
        assert!(
            store
                .read_child(root.id, child.id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_some()
        );

        // Switch also succeeds and recovers children on activation.
        let other = record_for(finalized_session("other"), Utc::now());
        store.write(&other).unwrap();
        let other_child = record_for(delegated(Session::new(), other.id), Utc::now());
        store.write(&other_child).unwrap();
        let prepared = runtime.prepare_switch(other.id).unwrap();
        let switched = runtime.activate_switch(prepared).unwrap();
        assert_eq!(switched.id(), other.id);
        assert!(
            store
                .read_child(other.id, other_child.id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_some()
        );

        // records() outside the children() path is unaffected: a corrupt file still
        // fails a root-level scan.
        assert!(store.roots().is_err());
    }

    #[test]
    fn switch_recovers_children_only_on_activation() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let target = record_for(finalized_session("target"), Utc::now());
        let child = record_for(delegated(Session::new(), target.id), Utc::now());
        store.write(&target).unwrap();
        store.write(&child).unwrap();
        let (mut runtime, _) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let prepared = runtime.prepare_switch(target.id).unwrap();
        assert_eq!(store.read_child(target.id, child.id).unwrap(), child);
        runtime.activate_switch(prepared).unwrap();
        assert!(
            store
                .read_child(target.id, child.id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_some()
        );
    }

    #[test]
    fn child_terminal_outcomes_survive_repeated_recovery_unchanged() {
        use crate::agent::types::RunOutcome;
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let parent = Uuid::new_v4();
        let (runtime, _) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        for outcome in [
            RunOutcome::Completed {
                response: "unable to solve".into(),
            },
            RunOutcome::Failed {
                error: "network".into(),
                incomplete_response: "partial".into(),
            },
            RunOutcome::Cancelled {
                incomplete_response: "partial".into(),
            },
            RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            },
        ] {
            let mut child = record_for(
                delegated(finalized_session("assignment"), parent),
                Utc::now(),
            );
            child.session.delegation_mut().unwrap().outcome = Some(outcome);
            store.write(&child).unwrap();
            let bytes = std::fs::read(store.child_session_path(parent, child.id)).unwrap();
            runtime.recover_children(parent).unwrap();
            runtime.recover_children(parent).unwrap();
            assert_eq!(
                std::fs::read(store.child_session_path(parent, child.id)).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn todos_restore_on_continue_resume_and_switch_without_history_replay() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut records = Vec::new();
        for (index, label) in ["first", "second"].into_iter().enumerate() {
            let mut value = serde_json::to_value(finalized_session(label)).unwrap();
            value["todos"] = serde_json::json!([{"content": label, "status": "todo"}]);
            let session = serde_json::from_value(value).unwrap();
            let record = record_for(session, Utc::now() + Duration::seconds(index as i64));
            store.write(&record).unwrap();
            records.push(record);
        }
        let (mut runtime, continued) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Continue).unwrap();
        assert_eq!(
            serde_json::to_value(&continued).unwrap()["todos"][0]["content"],
            "second"
        );
        let (_, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(records[0].id)).unwrap();
        assert_eq!(
            serde_json::to_value(&resumed).unwrap()["todos"][0]["content"],
            "first"
        );
        let prepared = runtime.prepare_switch(records[0].id).unwrap();
        let switched = runtime.activate_switch(prepared).unwrap();
        assert_eq!(
            serde_json::to_value(&switched).unwrap()["todos"][0]["content"],
            "first"
        );
        let new_session = runtime.begin_new_session(CallSettings::default());
        assert_eq!(
            serde_json::to_value(new_session).unwrap()["todos"],
            serde_json::json!([])
        );
        assert_eq!(
            runtime.store().read(records[1].id).unwrap().session,
            continued
        );
    }

    #[test]
    fn start_new_does_not_create_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());

        let (_runtime, session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();

        assert!(session.turns().is_empty());
        assert!(!dir.path().join("sessions").exists());
    }

    #[test]
    fn continue_loads_latest_session_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let older = record_for(finalized_session("older"), Utc::now());
        let newer = record_for(
            finalized_session("newer"),
            Utc::now() + Duration::seconds(10),
        );
        store.write(&older).unwrap();
        store.write(&newer).unwrap();

        let (_runtime, session) =
            SessionRuntime::start(store, StartupSessionMode::Continue).unwrap();

        assert_eq!(session.id(), newer.id);
    }

    #[test]
    fn continue_rewrites_stored_submitting_user_turn_to_ready() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_session("submitting");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, session) =
            SessionRuntime::start(store, StartupSessionMode::Continue).unwrap();

        assert_eq!(session.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&session.turns()[0]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn continue_without_stored_session_returns_project_scoped_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());

        let err = SessionRuntime::start(store, StartupSessionMode::Continue).unwrap_err();

        assert!(matches!(
            err,
            SessionRuntimeError::NoStoredSessionForProject { .. }
        ));
    }

    #[test]
    fn resume_rewrites_stored_submitting_user_turn_to_ready() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_session("submitting");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(resumed.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&resumed.turns()[0]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn resume_preserves_stored_submitting_and_pending_turns() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_with_pending_session("submitting", "pending");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(resumed.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&resumed.turns()[0]),
            Some(UserTurnStatus::Ready)
        );
        assert_eq!(
            user_turn_text(&resumed.turns()[0]).as_deref(),
            Some("submitting")
        );
        assert_eq!(
            user_turn_text(&resumed.turns()[1]).as_deref(),
            Some("pending")
        );
        assert_eq!(resumed.turns().len(), 2);
    }

    #[test]
    fn resume_checkpoints_materializing_removal_and_exposes_restoration() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut session = Session::default();
        let turn_id = session
            .create_pending_user_turn(UserMessage::new("retry @\"missing file.txt\" explicitly"));
        session
            .append_to_user_turn(turn_id, UserMessage::new("keep this too"))
            .unwrap();
        session.start_user_turn_materialization(turn_id).unwrap();
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(record.id)).unwrap();

        assert!(resumed.turns().is_empty());
        assert_eq!(
            resumed.pending_restorations(),
            vec![RestoredUserTurn {
                turn_id,
                items: vec![
                    "retry @\"missing file.txt\" explicitly".to_string(),
                    "keep this too".to_string(),
                ],
            }]
        );
        assert!(store.read(record.id).unwrap().session.turns().is_empty());
    }

    #[test]
    fn recovery_text_survives_restart_before_ui_receives_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut session = Session::default();
        let id = session.create_pending_user_turn(UserMessage::new("recover @missing.txt"));
        session.start_user_turn_materialization(id).unwrap();
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();
        let _ =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(record.id)).unwrap();
        let (_, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();
        assert!(
            !resumed.pending_restorations().is_empty(),
            "cleanup must retain a durable restoration copy"
        );
    }

    #[test]
    fn restoration_acknowledgment_is_durable_idempotent_and_session_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("restore me"));
        session.reject_user_turn(turn_id).unwrap();
        runtime.persist(&session).unwrap();
        let original = session.id();
        let before = store.read(original).unwrap();
        let mut other = runtime.begin_new_session(CallSettings::default());
        runtime.persist(&other).unwrap();
        runtime
            .acknowledge_restorations(&mut other, original, &[turn_id])
            .unwrap();
        runtime
            .acknowledge_restorations(&mut other, original, &[turn_id])
            .unwrap();
        let after = store.read(original).unwrap();
        assert!(after.session.pending_restorations().is_empty());
        assert_eq!(
            after.updated_at, before.updated_at,
            "ack must not change which session is latest"
        );
        assert_ne!(other.id(), original);
        let other_id = other.create_pending_user_turn(UserMessage::new("other text"));
        other.reject_user_turn(other_id).unwrap();
        runtime.persist(&other).unwrap();
        let id = other.id();
        runtime
            .acknowledge_restorations(&mut other, id, &[other_id])
            .unwrap();
        let (_, resumed) = SessionRuntime::start(store, StartupSessionMode::Resume(id)).unwrap();
        assert!(resumed.pending_restorations().is_empty());
    }

    #[test]
    fn failed_restoration_acknowledgment_keeps_memory_and_disk_recoverable() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("restore me"));
        session.reject_user_turn(turn_id).unwrap();
        runtime.persist(&session).unwrap();
        let original_path = store.session_path(session.id());
        // Preserve the record at a backup path and force the atomic replace to fail.
        let backup = original_path.with_extension("backup");
        std::fs::rename(&original_path, &backup).unwrap();
        std::fs::create_dir(&original_path).unwrap();
        let id = session.id();
        assert!(
            runtime
                .acknowledge_restorations(&mut session, id, &[turn_id])
                .is_err()
        );
        assert_eq!(session.pending_restorations().len(), 1);
        let durable: SessionRecord =
            serde_json::from_slice(&std::fs::read(backup).unwrap()).unwrap();
        assert_eq!(
            durable.session.pending_restorations(),
            session.pending_restorations()
        );
    }

    #[test]
    fn resume_keeps_submitting_turns_distinct_and_ready_snapshots_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut session = Session::default();
        let first = session.create_pending_user_turn(UserMessage::new("first"));
        let second = session.create_pending_user_turn(UserMessage::new("second"));
        session.mark_user_turn_ready(first).unwrap();
        session.mark_user_turn_ready(second).unwrap();
        assert_eq!(session.select_ready_user_turns(), vec![first, second]);
        let snapshotted = session.create_pending_user_turn(UserMessage::new("snapshotted"));
        session
            .start_user_turn_materialization(snapshotted)
            .unwrap();
        session
            .attach_user_turn_snapshots(
                snapshotted,
                vec![ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: Uuid::new_v4(),
                    source_sha256: None,
                    provider_item_id: None,
                    call_id: Some("user_read_1".to_string()),
                    name: "read".to_string(),
                    status: ToolItemStatus::Completed,
                    input: r#"{"path":"notes.txt","offset":1,"limit":2000}"#.to_string(),
                    output: (Some("1:durable".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }],
            )
            .unwrap();
        let ready_before = serde_json::to_vec(&session.turns()[2]).unwrap();
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(resumed.turns().len(), 3);
        assert_eq!(
            user_turn_text(&resumed.turns()[0]).as_deref(),
            Some("first")
        );
        assert_eq!(
            user_turn_text(&resumed.turns()[1]).as_deref(),
            Some("second")
        );
        assert_eq!(
            user_turn_status(&resumed.turns()[0]),
            Some(UserTurnStatus::Ready)
        );
        assert_eq!(
            user_turn_status(&resumed.turns()[1]),
            Some(UserTurnStatus::Ready)
        );
        assert_eq!(
            serde_json::to_vec(&resumed.turns()[2]).unwrap(),
            ready_before
        );
    }

    #[test]
    fn persist_creates_record_on_first_boundary_and_preserves_created_at() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.create_pending_user_turn(UserMessage::new("hello"));

        runtime.persist(&session).unwrap();
        let first = store.read(session.id()).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(5));
        runtime.persist(&session).unwrap();
        let second = store.read(session.id()).unwrap();

        assert_eq!(first.created_at, second.created_at);
        assert!(second.updated_at >= first.updated_at);
    }

    #[test]
    fn begin_new_session_resets_active_record_and_preserves_requested_settings() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, _) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();

        let session = runtime.begin_new_session(CallSettings::with_model("custom/model"));

        assert_eq!(session.settings().model, "custom/model");
    }

    #[test]
    fn switch_to_loads_requested_project_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let first = record_for(finalized_session("first"), Utc::now());
        let second = record_for(
            finalized_session("second"),
            Utc::now() + Duration::seconds(1),
        );
        store.write(&first).unwrap();
        store.write(&second).unwrap();
        let (mut runtime, session) =
            SessionRuntime::start(store, StartupSessionMode::Resume(first.id)).unwrap();

        assert_eq!(session.id(), first.id);

        let prepared = runtime.prepare_switch(second.id).unwrap();
        let switched = runtime.activate_switch(prepared).unwrap();

        assert_eq!(switched.id(), second.id);
    }

    #[test]
    fn switch_to_rewrites_stored_submitting_user_turn_to_ready() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let first = record_for(finalized_session("first"), Utc::now());
        let second = record_for(
            submitting_session("submitting"),
            Utc::now() + Duration::seconds(1),
        );
        store.write(&first).unwrap();
        store.write(&second).unwrap();
        let (mut runtime, _) =
            SessionRuntime::start(store, StartupSessionMode::Resume(first.id)).unwrap();

        let prepared = runtime.prepare_switch(second.id).unwrap();
        let switched = runtime.activate_switch(prepared).unwrap();

        assert_eq!(switched.submitting_user_turn_id(), None);
        assert_eq!(
            user_turn_status(&switched.turns()[0]),
            Some(UserTurnStatus::Ready)
        );
    }

    #[test]
    fn preparing_switch_does_not_checkpoint_target_before_activation() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let first = record_for(finalized_session("first"), Utc::now());
        let mut target_session = Session::default();
        let target_turn = target_session.create_pending_user_turn(UserMessage::new("restore me"));
        target_session
            .start_user_turn_materialization(target_turn)
            .unwrap();
        let target = record_for(target_session, Utc::now() + Duration::seconds(1));
        store.write(&first).unwrap();
        store.write(&target).unwrap();
        let (mut runtime, _) =
            SessionRuntime::start(store.clone(), StartupSessionMode::Resume(first.id)).unwrap();

        let prepared = runtime.prepare_switch(target.id).unwrap();

        assert_eq!(
            user_turn_status(&store.read(target.id).unwrap().session.turns()[0]),
            Some(UserTurnStatus::Materializing)
        );

        let _ = runtime.activate_switch(prepared).unwrap();

        assert!(store.read(target.id).unwrap().session.turns().is_empty());
    }

    #[test]
    fn resume_interrupts_stored_awaiting_tool_response_turn_and_cancels_open_tools() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (session, tool_id) = awaiting_tool_response_session();
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        let Turn::Assistant(assistant) = resumed.turns().last().unwrap() else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status(), TurnStatus::Interrupted);
        assert_eq!(
            resumed.tool_item_status(tool_id),
            Some(ToolItemStatus::Cancelled)
        );
    }

    #[test]
    fn resume_interrupts_stale_shell_calls_and_cancels_other_open_tools() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let shell_id = Uuid::new_v4();
        let other_id = Uuid::new_v4();
        let session = Session {
            turns: vec![Turn::Assistant(AssistantTurn {
                attribution: None,
                id: Uuid::new_v4(),
                started_at: Utc::now(),
                ended_at: None,
                items: vec![
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: Some(serde_json::json!({"command":"pwd"})),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        id: shell_id,
                        source_sha256: None,
                        provider_item_id: Some("fc_shell".to_string()),
                        call_id: Some("call_shell".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::AwaitingApproval,
                        input: "pwd".to_string(),
                        output: None,
                    }),
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: None,
                        approval: None,
                        id: other_id,
                        source_sha256: None,
                        provider_item_id: None,
                        call_id: None,
                        name: "approval".to_string(),
                        status: ToolItemStatus::Pending,
                        input: "Need approval?".to_string(),
                        output: None,
                    }),
                ],
                status: TurnStatus::AwaitingToolResponse,
            })],
            ..Session::default()
        };
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(
            resumed.tool_item_status(shell_id),
            Some(ToolItemStatus::Cancelled)
        );
        assert_eq!(
            resumed.tool_item_status(other_id),
            Some(ToolItemStatus::Cancelled)
        );
    }

    #[test]
    fn resume_interrupts_every_stale_shell_state_with_a_structured_result() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let shell_ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let session = Session {
            turns: vec![Turn::Assistant(AssistantTurn {
                attribution: None,
                id: Uuid::new_v4(),
                started_at: Utc::now(),
                ended_at: None,
                items: [
                    ToolItemStatus::AwaitingApproval,
                    ToolItemStatus::Approved,
                    ToolItemStatus::Running,
                ]
                .into_iter()
                .zip(shell_ids)
                .enumerate()
                .map(|(index, (status, id))| {
                    Item::Tool(ToolItem {
                        format: crate::agent::types::ToolRecordFormat::V1,
                        canonical_arguments: Some(serde_json::json!({"command":"pwd"})),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        id,
                        source_sha256: None,
                        provider_item_id: Some(format!("fc_shell_{index}")),
                        call_id: Some(format!("call_shell_{index}")),
                        name: "shell".to_string(),
                        status,
                        input: r#"{"command":"pwd"}"#.to_string(),
                        output: None,
                    })
                })
                .collect(),
                status: TurnStatus::AwaitingToolResponse,
            })],
            ..Session::default()
        };
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        for (index, shell_id) in shell_ids.into_iter().enumerate() {
            let expected = if index == 2 {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            };
            assert_eq!(resumed.tool_item_status(shell_id), Some(expected));
        }
        resumed.validate().unwrap();
    }

    #[test]
    fn switch_to_interrupts_stored_awaiting_tool_response_turn() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let first = record_for(finalized_session("first"), Utc::now());
        let (second_session, tool_id) = awaiting_tool_response_session();
        let second = record_for(second_session, Utc::now() + Duration::seconds(1));
        store.write(&first).unwrap();
        store.write(&second).unwrap();
        let (mut runtime, _) =
            SessionRuntime::start(store, StartupSessionMode::Resume(first.id)).unwrap();

        let prepared = runtime.prepare_switch(second.id).unwrap();
        let switched = runtime.activate_switch(prepared).unwrap();

        let Turn::Assistant(assistant) = switched.turns().last().unwrap() else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status(), TurnStatus::Interrupted);
        assert_eq!(
            switched.tool_item_status(tool_id),
            Some(ToolItemStatus::Cancelled)
        );
    }

    #[test]
    fn persist_and_recover_streaming_tool_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
            .unwrap();

        runtime.persist(&session).unwrap();
        let (_, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();

        let Turn::Assistant(assistant) = resumed.turns().last().unwrap() else {
            panic!("expected assistant turn");
        };
        assert_eq!(assistant.status(), TurnStatus::Interrupted);
        assert_eq!(
            resumed.tool_item_status(tool_id),
            Some(ToolItemStatus::Cancelled)
        );
    }

    #[test]
    fn persist_drops_streaming_text_but_retains_tool_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.start_assistant_turn();
        session.append_response_text("non-durable token");
        session
            .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
            .unwrap();

        runtime.persist(&session).unwrap();
        let stored = store.read(session.id()).unwrap();

        let Turn::Assistant(assistant) = stored.session.turns().last().unwrap() else {
            panic!("expected assistant turn");
        };
        assert!(
            assistant
                .items()
                .iter()
                .all(|item| matches!(item, Item::Tool(_)))
        );
    }

    fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
        match turn {
            Turn::User(user) => Some(user.status()),
            Turn::Assistant(_) | Turn::Summary(_) => None,
        }
    }

    fn user_turn_text(turn: &Turn) -> Option<String> {
        match turn {
            Turn::User(user) => Some(user.text()),
            Turn::Assistant(_) | Turn::Summary(_) => None,
        }
    }
}
