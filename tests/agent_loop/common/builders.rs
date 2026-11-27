use super::*;

/// A loop config over the real workspace tools, in the Client Environment's shell.
pub(crate) fn workspace_config<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    session: Session,
    live: LiveSession,
    workspace: PathBuf,
    limits: ToolLimits,
) -> LoopConfig<P> {
    let shell = miso::project::ClientEnv::capture().shell();
    config_in(
        commands,
        provider,
        session,
        live,
        (workspace, shell),
        limits,
        Arc::default(),
    )
}

/// As `workspace_config`, in `/bin/sh` and with the given skills.
pub(crate) fn sh_workspace_config<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    session: Session,
    live: LiveSession,
    workspace: PathBuf,
    limits: ToolLimits,
    skills: Arc<miso::skills::SkillCatalog>,
) -> LoopConfig<P> {
    config_in(
        commands,
        provider,
        session,
        live,
        (workspace, PathBuf::from("/bin/sh")),
        limits,
        skills,
    )
}

fn config_in<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    session: Session,
    live: LiveSession,
    (workspace, shell): (PathBuf, PathBuf),
    limits: ToolLimits,
    skills: Arc<miso::skills::SkillCatalog>,
) -> LoopConfig<P> {
    let registry = workspace_tools(workspace, shell, &limits, skills.clone()).unwrap();
    LoopConfig {
        limits,
        skills,
        ..LoopConfig::new(commands, provider, session, live, registry)
    }
}

pub(crate) async fn agent_task<P: Provider + Send + Sync + 'static>(
    command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: LiveSession,
) -> Result<(), AgentError> {
    run_agent_loop(LoopConfig {
        settings: initial_settings,
        ..workspace_config(
            command_rx,
            provider,
            initial_session,
            session_runtime,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    })
    .await
    .map(|_| ())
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
    assert!(
        matches!(
            tool_status,
            ToolItemStatus::Pending | ToolItemStatus::Running | ToolItemStatus::Completed
        ),
        "paused_tool_session cannot build {tool_status:?}"
    );
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(user_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text(assistant_text);
    // Reach each status through the same transitions the runtime uses: a
    // provider call starts Pending, is prepared with canonical arguments
    // (needed to Complete or Run), then started when it should be Running.
    let tool_item_id = session
        .append_provider_tool_call("fc_paused", "call_paused", "approval", "Need approval?")
        .expect("streaming assistant turn should accept tool items");
    session
        .prepare_provider_tool(
            tool_item_id,
            miso::tool::GateRequest::new(serde_json::json!({})),
        )
        .expect("a pending provider call can be prepared");
    if tool_status == ToolItemStatus::Running {
        session
            .start_provider_tool_item(tool_item_id)
            .expect("a prepared provider call can start");
    }
    let _ = session.await_tool_response();
    if tool_status == ToolItemStatus::Completed {
        session
            .complete_tool_item(tool_item_id, UserMessage::new("approved"))
            .expect("pending tool item should accept completion");
    }
    (session, tool_item_id)
}
