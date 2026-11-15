use super::*;

pub(crate) async fn agent_task<P: Provider + Send + 'static>(
    command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: LiveSession,
) -> Result<(), AgentError> {
    agent_task_with_modes(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    )
    .await
}

pub(crate) fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

pub(crate) fn origin() -> miso::project::SessionOrigin {
    miso::project::SessionOrigin::new("/tmp/projects/miso".into(), "/tmp/projects/miso".into())
        .unwrap()
}

pub(crate) fn session_store(root: &Path) -> SessionStore {
    SessionStore::new(root.to_path_buf(), project(), origin())
}

pub(crate) fn stored_record(session: Session, updated_at: chrono::DateTime<Utc>) -> SessionRecord {
    SessionRecord::new(
        origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

pub(crate) fn finalized_session(user_text: &str, assistant_text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(user_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text(assistant_text);
    session.finalize_assistant_turn().unwrap();
    session
}

pub(crate) fn materializing_session(items: &[&str]) -> (Session, Uuid) {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(items[0]))
        .unwrap();
    for item in &items[1..] {
        session
            .append_to_user_turn(turn_id, UserMessage::new(*item))
            .unwrap();
    }
    session.start_user_turn_materialization(turn_id).unwrap();
    (session, turn_id)
}

pub(crate) fn paused_tool_session(
    user_text: &str,
    assistant_text: &str,
    tool_status: ToolItemStatus,
) -> (Session, ItemId) {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(user_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text(assistant_text);
    // A terminal status can no longer be constructed directly through
    // `append_tool_call` (miso-0ff.27: `ToolItemLifecycle` requires a real
    // `ToolResult` for any terminal status) -- reach `Completed` through the
    // same Pending -> AwaitingToolResponse -> Completed transition the
    // runtime itself uses, rather than constructing an already-terminal
    // state directly. A provider call is only completed once the scheduler
    // has resolved its canonical arguments, so a pending item is prepared.
    let tool_item_id = session
        .append_tool_call(
            "approval",
            "Need approval?",
            if tool_status == ToolItemStatus::Completed {
                ToolItemStatus::Pending
            } else {
                tool_status
            },
        )
        .expect("streaming assistant turn should accept tool items");
    if matches!(
        tool_status,
        ToolItemStatus::Pending | ToolItemStatus::Completed
    ) {
        session
            .prepare_provider_tool(
                tool_item_id,
                miso::tool::GateRequest::new(serde_json::json!({})),
            )
            .expect("a pending provider call can be prepared");
    }
    let _ = session.await_tool_response();
    if tool_status == ToolItemStatus::Completed {
        session
            .complete_tool_item(tool_item_id, UserMessage::new("approved"))
            .expect("pending tool item should accept completion");
    }
    (session, tool_item_id)
}
