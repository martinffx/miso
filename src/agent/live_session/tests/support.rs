use super::*;

pub(super) fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

pub(super) fn finalized_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text("done");
    session.finalize_assistant_turn().unwrap();
    session
}

pub(super) fn awaiting_tool_response_session() -> (Session, crate::agent::types::ItemId) {
    let mut session = finalized_session("first");
    let tool_id = Uuid::new_v4();
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            Utc::now(),
            vec![Item::Tool(
                ToolItem::fixture("approval", "Need approval?", ToolItemStatus::Pending, None)
                    .with_id(tool_id),
            )],
        )));
    (session, tool_id)
}

pub(super) fn submitting_session(text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let _ = session.select_ready_user_turns();
    session
}

pub(super) fn record_for(session: Session, updated_at: DateTime<Utc>) -> SessionRecord {
    SessionRecord::new(
        crate::session_store::test_origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

/// Seeds a record through the store, the way a previous run would have left it.
pub(super) fn seed(store: &SessionStore, session: &Session) {
    store
        .write(&record_for(session.clone(), Utc::now()))
        .unwrap();
}

pub(super) fn delegated(session: Session, parent: Uuid) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    Session::delegated_from(
        session,
        DelegationMetadata::new(
            parent,
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

pub(super) fn config_with_model(model: &str) -> crate::config::Config {
    crate::config::Config {
        model: model.parse().unwrap(),
        ..crate::config::Config::default()
    }
}

pub(super) const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);

pub(super) fn add_finished_user_turn(session: &mut Session, text: &str) {
    let id = session
        .create_pending_user_turn(UserMessage::new(text))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    let selected = session.select_ready_user_turns();
    session.mark_submitting_user_turns_done(&selected).unwrap();
}

pub(super) async fn wait_for_writes(live: &LiveSession, writes: u64) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while live.write_count() < writes {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected {writes} writes, saw {}", live.write_count()));
}

pub(super) fn record_at(
    origin: &crate::project::SessionOrigin,
    session: Session,
    updated_at: DateTime<Utc>,
) -> SessionRecord {
    SessionRecord::new(
        origin.clone(),
        None,
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

pub(super) fn store_for(state: &Path, origin: &crate::project::SessionOrigin) -> SessionStore {
    let project = Project::from_origin(origin).unwrap();
    SessionStore::new(state.to_path_buf(), project, origin.clone())
}

pub(super) fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

pub(super) fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

pub(super) fn new_live() -> (tempfile::TempDir, LiveSession, SessionView) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), project());
    let (live, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    (dir, live, view)
}

pub(super) fn progress() -> crate::tool::context::ToolProgress {
    crate::tool::context::ToolProgress {
        text: "working".into(),
        data: None,
    }
}

pub(super) fn subscribe(live: &LiveSession) -> watch::Receiver<Session> {
    live.published.subscribe()
}
