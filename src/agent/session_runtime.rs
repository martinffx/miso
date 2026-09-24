use crate::agent::types::{CallSettings, Session, Turn, TurnStatus};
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
                let _ = store.read(session_id)?;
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
                Ok((
                    Self {
                        store,
                        active_record: Some(ActiveRecord::from_record(&record)),
                    },
                    recover_startup_session(record.session),
                ))
            }
            StartupSessionMode::Resume(session_id) => {
                let record = store.read(session_id)?;
                Ok((
                    Self {
                        store,
                        active_record: Some(ActiveRecord::from_record(&record)),
                    },
                    recover_startup_session(record.session),
                ))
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

    pub fn switch_to(&mut self, session_id: Uuid) -> Result<Session, SessionRuntimeError> {
        let record = self.store.read(session_id)?;
        self.active_record = Some(ActiveRecord::from_record(&record));
        Ok(recover_startup_session(record.session))
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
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

fn recover_startup_session(mut session: Session) -> Session {
    if session.has_submitting_user_turn() {
        let _ = session.revert_submitting_user_turn_to_pending();
    }
    let _ = session.recover_open_tool_response_turns();
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, ToolItem, ToolItemStatus, UserMessage, UserTurnStatus,
    };
    use crate::project::Project;
    use chrono::Duration;
    use std::path::Path;

    fn project() -> Project {
        Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
    }

    fn finalized_session(text: &str) -> Session {
        let mut session = Session::default();
        session.create_submitting_user_turn(UserMessage::new(text));
        let _ = session.mark_submitting_user_turn_done();
        session.start_assistant_turn();
        session.append_response_text("done");
        session.finalize_assistant_turn().unwrap();
        session
    }

    fn awaiting_tool_response_session() -> (Session, crate::agent::types::ItemId) {
        let mut session = finalized_session("first");
        let tool_id = Uuid::new_v4();
        session.turns.push(Turn::Assistant(AssistantTurn {
            id: Uuid::new_v4(),
            started_at: Utc::now(),
            ended_at: None,
            items: vec![Item::Tool(ToolItem {
                id: tool_id,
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
        session.create_submitting_user_turn(UserMessage::new(text));
        session
    }

    fn submitting_with_pending_session(submitting_text: &str, pending_text: &str) -> Session {
        let mut session = Session::default();
        session.create_submitting_user_turn(UserMessage::new(submitting_text));
        session.append_to_pending_user_turn(UserMessage::new(pending_text));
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
    fn continue_rewrites_stored_submitting_user_turn_to_pending() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_session("submitting");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, session) =
            SessionRuntime::start(store, StartupSessionMode::Continue).unwrap();

        assert_eq!(session.submitting_user_turn_id(), None);
        assert!(session.pending_user_turn_id().is_some());
        assert_eq!(
            user_turn_status(&session.turns()[0]),
            Some(UserTurnStatus::Pending)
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
    fn resume_rewrites_stored_submitting_user_turn_to_pending() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_session("submitting");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(resumed.submitting_user_turn_id(), None);
        assert!(resumed.pending_user_turn_id().is_some());
        assert_eq!(
            user_turn_status(&resumed.turns()[0]),
            Some(UserTurnStatus::Pending)
        );
    }

    #[test]
    fn resume_merges_stored_submitting_turn_into_existing_pending_turn() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let session = submitting_with_pending_session("submitting", "pending");
        let record = record_for(session, Utc::now());
        store.write(&record).unwrap();

        let (_runtime, resumed) =
            SessionRuntime::start(store, StartupSessionMode::Resume(record.id)).unwrap();

        assert_eq!(resumed.submitting_user_turn_id(), None);
        assert_eq!(
            resumed.pending_user_turn_id(),
            user_turn_id(&resumed.turns()[0])
        );
        assert_eq!(
            user_turn_status(&resumed.turns()[0]),
            Some(UserTurnStatus::Pending)
        );
        assert_eq!(
            user_turn_text(&resumed.turns()[0]).as_deref(),
            Some("submitting\n\npending")
        );
        assert_eq!(resumed.turns().len(), 1);
    }

    #[test]
    fn persist_creates_record_on_first_boundary_and_preserves_created_at() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.append_to_pending_user_turn(UserMessage::new("hello"));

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

        let switched = runtime.switch_to(second.id).unwrap();

        assert_eq!(switched.id(), second.id);
    }

    #[test]
    fn switch_to_rewrites_stored_submitting_user_turn_to_pending() {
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

        let switched = runtime.switch_to(second.id).unwrap();

        assert_eq!(switched.submitting_user_turn_id(), None);
        assert!(switched.pending_user_turn_id().is_some());
        assert_eq!(
            user_turn_status(&switched.turns()[0]),
            Some(UserTurnStatus::Pending)
        );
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
                id: Uuid::new_v4(),
                started_at: Utc::now(),
                ended_at: None,
                items: vec![
                    Item::Tool(ToolItem {
                        id: shell_id,
                        provider_item_id: Some("fc_shell".to_string()),
                        call_id: Some("call_shell".to_string()),
                        name: "shell".to_string(),
                        status: ToolItemStatus::AwaitingApproval,
                        input: "pwd".to_string(),
                        output: None,
                    }),
                    Item::Tool(ToolItem {
                        id: other_id,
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
            Some(ToolItemStatus::Interrupted)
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
                        id,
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

        for shell_id in shell_ids {
            assert_eq!(
                resumed.tool_item_status(shell_id),
                Some(ToolItemStatus::Interrupted)
            );
            assert_eq!(
                resumed.tool_item_output(shell_id),
                Some(r#"{"status":"interrupted","stdout":"","stderr":""}"#)
            );
        }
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

        let switched = runtime.switch_to(second.id).unwrap();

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

    fn user_turn_id(turn: &Turn) -> Option<crate::agent::types::TurnId> {
        match turn {
            Turn::User(user) => Some(user.id()),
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
