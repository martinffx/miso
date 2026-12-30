use super::*;
use miso_core::types::apply_certain_decider;
use miso_core::types::apply_decider;
use miso_core::types::{apply_response_text, apply_start_assistant_turn};
use miso_tools::ToolRegistry;

/// A loop config over the real workspace tools, in the Client Environment's shell.
pub(crate) fn workspace_config<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    live: LiveSession,
    workspace: PathBuf,
    limits: ToolLimits,
) -> LoopConfig<P> {
    let shell = miso_core::project::ClientEnv::capture().shell();
    config_in(
        commands,
        provider,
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
    live: LiveSession,
    workspace: PathBuf,
    limits: ToolLimits,
    skills: Arc<miso_core::skills::SkillCatalog>,
) -> LoopConfig<P> {
    config_in(
        commands,
        provider,
        live,
        (workspace, PathBuf::from("/bin/sh")),
        limits,
        skills,
    )
}

fn config_in<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    live: LiveSession,
    (workspace, shell): (PathBuf, PathBuf),
    limits: ToolLimits,
    skills: Arc<miso_core::skills::SkillCatalog>,
) -> LoopConfig<P> {
    let registry = workspace_tools(workspace, shell, &limits, skills.clone()).unwrap();
    LoopConfig {
        limits,
        skills,
        ..LoopConfig::new(commands, provider, live, registry)
    }
}

pub(crate) async fn agent_task<P: Provider + Send + Sync + 'static>(
    command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    initial_settings: CallSettings,
    session_runtime: LiveSession,
) -> Result<Session, AgentError> {
    run_agent_loop(LoopConfig {
        settings: initial_settings,
        ..workspace_config(
            command_rx,
            provider,
            session_runtime,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    })
    .await
}

/// A loop config whose only `write` is `HeldWrite`: a call admitted for it stays Running until the
/// loop cancels it, so a test holds a tool in flight without racing its own execution.
pub(crate) fn held_write_config<P>(
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    provider: P,
    live: LiveSession,
    limits: ToolLimits,
) -> LoopConfig<P> {
    let mut registry = ToolRegistry::default();
    registry.register(Arc::new(HeldWrite::new())).unwrap();
    LoopConfig {
        limits,
        ..LoopConfig::new(commands, provider, live, Arc::new(registry))
    }
}

pub(crate) fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

pub(crate) fn origin() -> miso_core::project::SessionOrigin {
    miso_core::project::SessionOrigin::new("/tmp/projects/miso".into(), "/tmp/projects/miso".into())
        .unwrap()
}

pub(crate) fn session_store(root: &Path) -> SessionStore {
    SessionStore::new(root.to_path_buf(), project(), origin())
}

pub(crate) fn stored_record(session: Session, updated_at: chrono::DateTime<Utc>) -> StoredSession {
    StoredSession::new(
        origin(),
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

pub(crate) fn finalized_session(user_text: &str, assistant_text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(user_text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let turn_ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let _ = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&turn_ids)
    });
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, assistant_text).unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    session
}

pub(crate) fn materializing_session(items: &[&str]) -> (Session, Uuid) {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(items[0]))
    })
    .unwrap();
    for item in &items[1..] {
        apply_decider(&mut session, |s| {
            s.append_to_user_turn(turn_id, UserMessage::new(*item))
        })
        .unwrap();
    }
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();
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
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(user_text))
    })
    .unwrap();
    let _ = apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id));
    let turn_ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let _ = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&turn_ids)
    });
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, assistant_text).unwrap();
    // A terminal status cannot be constructed directly (`ToolItemLifecycle` requires a real
    // `ToolResult` for one) -- reach `Completed` through the same Pending ->
    // AwaitingToolResponse -> Completed transition the runtime itself uses. A provider call is
    // only completed once the scheduler has resolved its canonical arguments, so the item is
    // prepared, and started when the test wants it Running.
    let tool_item_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_paused", "call_paused", "approval", "Need approval?")
    })
    .expect("streaming assistant turn should accept tool items");
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            tool_item_id,
            miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .expect("a pending provider call can be prepared");
    if tool_status == ToolItemStatus::Running {
        apply_decider(&mut session, |s| s.start_provider_tool_item(tool_item_id))
            .expect("a prepared provider call can start");
    }
    if tool_status == ToolItemStatus::Completed {
        // A second open call keeps the turn paused: with every call settled it would continue.
        // Prepared, so that the loop does not take it for one a restart cut off.
        let other = apply_decider(&mut session, |s| {
            s.append_provider_tool_call("fc_other", "call_other", "approval", "And this?")
        })
        .expect("streaming assistant turn should accept tool items");
        apply_decider(&mut session, |s| {
            s.prepare_provider_tool(
                other,
                miso_core::tool::GateRequest::new(serde_json::json!({})),
            )
        })
        .expect("a pending provider call can be prepared");
    }
    let _ = apply_certain_decider(&mut session, |s| s.await_tool_response());
    if tool_status == ToolItemStatus::Completed {
        apply_decider(&mut session, |s| {
            s.complete_tool_item(tool_item_id, UserMessage::new("approved"))
        })
        .expect("pending tool item should accept completion");
    }
    (session, tool_item_id)
}
