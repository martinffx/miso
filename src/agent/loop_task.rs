use crate::agent::projection::prompt_projection_for_pending_call_with_instructions;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::types::{CallSettings, Session};
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
use futures::StreamExt;
use std::pin::Pin;
use std::path::PathBuf;
use tokio::sync::mpsc;

/// The agent loop: a long-lived async task that owns one session.
///
/// Spawned once when the session starts. It owns the session as a stack local
/// and runs until the command channel closes.
///
/// Uses `tokio::select!` to process commands and stream events concurrently,
/// so cancellation can be handled mid-stream.
#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes<P: Provider>(
    mut command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    mut session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
) -> Result<(), AgentError> {
    if prompt_modes.get(&initial_mode_id).is_none() {
        return Err(AgentError::Config(format!(
            "unsupported mode '{initial_mode_id}'"
        )));
    }
    let mut session = initial_session;
    let _workspace_root = workspace_root;
    let mut runtime_settings = initial_settings;
    let mut active_mode_id = initial_mode_id;
    session.replace_settings(runtime_settings.clone());
    let mut allow_startup_call = has_user_turn_provider_start(&session);
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    if !session.turns().is_empty() && !send_snapshot(&event_tx, &session).await {
        return Ok(());
    }

    loop {
        if allow_startup_call
            && active_stream.is_none()
            && !session.is_in_flight()
            && can_start_provider_call(&session)
        {
            match wait_for_stream_start(
                &provider,
                &mut session,
                &mut session_runtime,
                &mut command_rx,
                &event_tx,
                &mut runtime_settings,
                &prompt_modes,
                &mut active_mode_id,
                &instruction_set,
                &mut allow_startup_call,
            )
            .await?
            {
                StartupAction::Started(stream) => {
                    active_stream = Some(stream);
                }
                StartupAction::Aborted => {}
                StartupAction::Shutdown => return Ok(()),
            }
            continue;
        }

        if active_stream.is_none() {
            let cmd = match command_rx.recv().await {
                Some(cmd) => cmd,
                None => {
                    shutdown_without_stream(&mut session, &mut session_runtime, &event_tx).await?;
                    break;
                }
            };
            if matches!(cmd, Command::Enqueue(_)) {
                allow_startup_call = true;
            }
            match process_idle_command(
                &mut session,
                &mut session_runtime,
                cmd,
                &event_tx,
                &mut runtime_settings,
                &prompt_modes,
                &mut active_mode_id,
                &mut allow_startup_call,
            )
            .await?
            {
                IdleAction::Continue => {}
                IdleAction::Shutdown => break,
            }
            continue;
        }

        let stream = active_stream.as_mut().expect("active stream must exist");
        tokio::select! {
            biased;
            cmd = command_rx.recv() => {
                match process_stream_command(
                    &mut session,
                    &mut session_runtime,
                    cmd,
                    &event_tx,
                    &mut runtime_settings,
                    &prompt_modes,
                    &mut active_mode_id,
                    &mut allow_startup_call,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => active_stream = None,
                    StreamCommandAction::Shutdown => return Ok(()),
                }
            }
            maybe_event = stream.next() => {
                match handle_stream_event(&mut session, &mut session_runtime, maybe_event, &event_tx, &mut allow_startup_call).await {
                    StreamEventAction::Continue => {}
                    StreamEventAction::DropStream => active_stream = None,
                    StreamEventAction::Shutdown => break,
                }
            }
        }
    }

    Ok(())
}

enum StartupAction {
    Started(Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>),
    Aborted,
    Shutdown,
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_stream_start<P: Provider>(
    provider: &P,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    instruction_set: &InstructionSet,
    allow_startup_call: &mut bool,
) -> Result<StartupAction, AgentError> {
    let continuation_start = session.has_assistant_continuation_ready();

    if !continuation_start && !session.has_submitting_user_turn() {
        let _ = session.promote_pending_user_turn_to_submitting();
    }
    let startup_mode = prompt_modes
        .get(active_mode_id)
        .ok_or_else(|| AgentError::Config(format!("unsupported mode '{active_mode_id}'")))?;
    let startup_prompt = prompt_projection_for_pending_call_with_instructions(
        startup_mode,
        instruction_set,
        session,
    );
    let startup_settings = runtime_settings.clone();
    let startup = provider.stream(session.id(), &startup_prompt, &startup_settings);
    tokio::pin!(startup);

    loop {
        tokio::select! {
            biased;
            cmd = command_rx.recv() => {
                match cmd {
                    Some(Command::Enqueue(msg)) => {
                        session.append_to_pending_user_turn(msg);
                        persist_boundary(session_runtime, session, event_tx).await;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::ToolResponse { .. }) => {
                        if !send_error(
                            event_tx,
                            AgentError::Other(
                                "tool responses require a paused assistant turn".to_string(),
                            ),
                        )
                        .await
                        {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::Cancel) => {
                        if continuation_start {
                            let _ = session.cancel_running_tool_items();
                            session.interrupt_assistant_turn();
                            *allow_startup_call = session.has_pending_user_turn();
                        } else {
                            let _ = session.revert_submitting_user_turn_to_pending();
                            *allow_startup_call = false;
                        }
                        persist_boundary(session_runtime, session, event_tx).await;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::Shutdown) => {
                        if continuation_start {
                            let _ = session.cancel_running_tool_items();
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session);
                        }
                        shutdown_without_stream(session, session_runtime, event_tx).await?;
                        return Ok(StartupAction::Shutdown);
                    }
                    Some(Command::NewSession) => {
                        if continuation_start {
                            let _ = session.cancel_running_tool_items();
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session);
                        }
                        if !session.turns().is_empty() {
                            persist_required(session_runtime, session, event_tx).await?;
                        }
                        *session = session_runtime.begin_new_session(runtime_settings.clone());
                        *allow_startup_call = false;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::SetModel(model)) => {
                        runtime_settings.model = model.clone();
                        session.set_model(model);
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::SetMode(mode_id)) => {
                        match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                            Ok(mode_id) => {
                                if !send_mode_changed(event_tx, mode_id).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                            Err(err) => {
                                if !send_error(event_tx, err).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                        }
                    }
                    Some(Command::SwitchSession(session_id)) => {
                        if continuation_start {
                            let _ = session.cancel_running_tool_items();
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session);
                        }
                        if !session.turns().is_empty() {
                            persist_required(session_runtime, session, event_tx).await?;
                        }
                        match session_runtime.switch_to(session_id) {
                            Ok(mut next_session) => {
                                next_session.replace_settings(runtime_settings.clone());
                                *session = next_session;
                                *allow_startup_call = has_user_turn_provider_start(session);
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                            Err(err) => {
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    None => {
                        if continuation_start {
                            let _ = session.cancel_running_tool_items();
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session);
                        }
                        shutdown_without_stream(session, session_runtime, event_tx).await?;
                        return Ok(StartupAction::Shutdown);
                    }
                }
            }
            stream = &mut startup => {
                if continuation_start {
                    let _ = session.resume_assistant_continuation();
                }
                return Ok(StartupAction::Started(stream));
            }
        }
    }
}

enum IdleAction {
    Continue,
    Shutdown,
}

#[allow(clippy::too_many_arguments)]
async fn process_idle_command(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Command,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    allow_startup_call: &mut bool,
) -> Result<IdleAction, AgentError> {
    match cmd {
        Command::Enqueue(msg) => {
            if session.has_active_assistant_turn() || session.has_pending_user_turn() {
                session.append_to_pending_user_turn(msg);
            } else {
                session.create_submitting_user_turn(msg);
            }
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) = session.complete_tool_item(tool_item_id, response) {
                if !send_error(event_tx, map_tool_item_update_error(err)).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            }

            if session.has_pending_user_turn() && !session.has_open_tool_item() {
                session.interrupt_assistant_turn();
                *allow_startup_call = true;
            } else if session.has_assistant_continuation_ready() {
                *allow_startup_call = true;
            }

            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::Cancel => {
            if session.has_active_assistant_turn() {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_pending_user_turn();
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return Ok(IdleAction::Shutdown);
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::Shutdown => {
            shutdown_without_stream(session, session_runtime, event_tx).await?;
            Ok(IdleAction::Shutdown)
        }
        Command::NewSession => {
            if !session.turns().is_empty() {
                persist_required(session_runtime, session, event_tx).await?;
            }
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::SetModel(model) => {
            runtime_settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::SetMode(mode_id) => {
            match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                Ok(mode_id) => {
                    if !send_mode_changed(event_tx, mode_id).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
                Err(err) => {
                    if !send_error(event_tx, err).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::SwitchSession(session_id) => match session_runtime.switch_to(session_id) {
            Ok(mut next_session) => {
                next_session.replace_settings(runtime_settings.clone());
                *session = next_session;
                *allow_startup_call = has_user_turn_provider_start(session);
                if !send_snapshot(event_tx, session).await {
                    return Ok(IdleAction::Shutdown);
                }
                Ok(IdleAction::Continue)
            }
            Err(err) => {
                if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                    return Ok(IdleAction::Shutdown);
                }
                Ok(IdleAction::Continue)
            }
        },
    }
}

enum StreamCommandAction {
    Continue,
    DropStream,
    Shutdown,
}

#[allow(clippy::too_many_arguments)]
async fn process_stream_command(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Option<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    allow_startup_call: &mut bool,
) -> Result<StreamCommandAction, AgentError> {
    match cmd {
        Some(Command::Enqueue(msg)) => {
            session.append_to_pending_user_turn(msg);
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown);
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::ToolResponse { .. }) => {
            if !send_error(
                event_tx,
                AgentError::Other("tool responses require a paused assistant turn".to_string()),
            )
            .await
            {
                return Ok(StreamCommandAction::Shutdown);
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Cancel) => {
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session);
                *allow_startup_call = false;
            } else {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_pending_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown);
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::Shutdown) => {
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session);
            } else {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            let _ = send_snapshot(event_tx, session).await;
            Ok(StreamCommandAction::Shutdown)
        }
        Some(Command::NewSession) => {
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session);
            } else {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown);
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::SetModel(model)) => {
            runtime_settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown);
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetMode(mode_id)) => {
            match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                Ok(mode_id) => {
                    if !send_mode_changed(event_tx, mode_id).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                }
                Err(err) => {
                    if !send_error(event_tx, err).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                }
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SwitchSession(session_id)) => {
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session);
            } else {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            match session_runtime.switch_to(session_id) {
                Ok(mut next_session) => {
                    next_session.replace_settings(runtime_settings.clone());
                    *session = next_session;
                    *allow_startup_call = has_user_turn_provider_start(session);
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                }
                Err(err) => {
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                    if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                        return Ok(StreamCommandAction::Shutdown);
                    }
                }
            }
            Ok(StreamCommandAction::DropStream)
        }
        None => {
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session);
            } else {
                let _ = session.cancel_running_tool_items();
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            let _ = send_snapshot(event_tx, session).await;
            Ok(StreamCommandAction::Shutdown)
        }
    }
}

fn map_tool_item_update_error(err: crate::agent::types::ToolItemUpdateError) -> AgentError {
    match err {
        crate::agent::types::ToolItemUpdateError::NoActiveAssistantTurn => {
            AgentError::Other("tool responses require a paused assistant turn".to_string())
        }
        crate::agent::types::ToolItemUpdateError::UnknownToolItem => {
            AgentError::Other("unknown tool item".to_string())
        }
        crate::agent::types::ToolItemUpdateError::RunningToolItem => {
            AgentError::Other("running tool item cannot accept a response".to_string())
        }
        crate::agent::types::ToolItemUpdateError::TerminalToolItem => {
            AgentError::Other("terminal tool item cannot accept a response".to_string())
        }
        crate::agent::types::ToolItemUpdateError::InvalidToolStatus => {
            AgentError::Other("tool item cannot transition to that status".to_string())
        }
    }
}

fn set_active_mode(
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    mode_id: String,
) -> Result<String, AgentError> {
    if prompt_modes.get(&mode_id).is_none() {
        return Err(AgentError::Config(format!("unsupported mode '{mode_id}'")));
    }

    *active_mode_id = mode_id.clone();
    Ok(mode_id)
}

enum StreamEventAction {
    Continue,
    DropStream,
    Shutdown,
}

async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
    allow_startup_call: &mut bool,
) -> StreamEventAction {
    match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            accept_submitting_turn_on_first_provider_event(session);
            session.append_response_text(&delta);
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session);
            session.append_reasoning_summary_delta(provider_id, &delta);
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            accept_submitting_turn_on_first_provider_event(session);
            session.start_reasoning_item(provider_id);
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            accept_submitting_turn_on_first_provider_event(session);
            session.complete_reasoning_item(
                reasoning.provider_id,
                reasoning.summaries,
                reasoning.content,
                reasoning.encrypted_content,
            );
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(
            ProviderEvent::ReasoningTextDelta { .. }
            | ProviderEvent::ToolCallStarted { .. }
            | ProviderEvent::ToolCallArgumentsDelta { .. }
            | ProviderEvent::ToolCallArgumentsDone { .. },
        ) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            accept_submitting_turn_on_first_provider_event(session);
            StreamEventAction::Continue
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            accept_submitting_turn_on_first_provider_event(session);
            let _ = session.finalize_assistant_turn();
            *allow_startup_call = session.has_pending_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::DropStream
        }
        Some(ProviderEvent::Error(err)) => {
            if session.has_submitting_user_turn() && !session.is_in_flight() {
                let _ = session.revert_submitting_user_turn_to_pending();
                *allow_startup_call = false;
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return StreamEventAction::Shutdown;
                }
                if !send_error(event_tx, AgentError::Provider(err)).await {
                    return StreamEventAction::Shutdown;
                }
                return StreamEventAction::DropStream;
            }
            let _ = session.cancel_running_tool_items();
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_pending_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            if !send_error(event_tx, AgentError::Provider(err)).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::DropStream
        }
        None => {
            if session.has_submitting_user_turn() && !session.is_in_flight() {
                let _ = session.revert_submitting_user_turn_to_pending();
                *allow_startup_call = false;
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return StreamEventAction::Shutdown;
                }
                return StreamEventAction::DropStream;
            }
            let _ = session.cancel_running_tool_items();
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_pending_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::DropStream
        }
    }
}

fn accept_submitting_turn_on_first_provider_event(session: &mut Session) {
    if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
        let _ = session.mark_submitting_user_turn_done();
        session.start_assistant_turn();
    }
}

fn can_start_provider_call(session: &Session) -> bool {
    ((session.has_pending_user_turn() || session.has_submitting_user_turn())
        && !session.has_active_assistant_turn())
        || session.has_assistant_continuation_ready()
}

fn has_user_turn_provider_start(session: &Session) -> bool {
    session.has_pending_user_turn() || session.has_submitting_user_turn()
}

fn recover_startup_gap_user_turn(session: &mut Session) {
    if session.has_submitting_user_turn() {
        let _ = session.revert_submitting_user_turn_to_pending();
    }
}

async fn shutdown_without_stream(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if !session.turns().is_empty() {
        persist_required(session_runtime, session, event_tx).await?;
    }
    Ok(())
}

/// Send a session snapshot to the UI.
/// Returns false if the event channel is closed (time to shut down).
async fn send_snapshot(event_tx: &mpsc::Sender<AgentEvent>, session: &Session) -> bool {
    event_tx
        .send(AgentEvent::SessionSnapshot(session.clone()))
        .await
        .is_ok()
}

async fn send_mode_changed(event_tx: &mpsc::Sender<AgentEvent>, mode_id: String) -> bool {
    event_tx
        .send(AgentEvent::ModeChanged(mode_id))
        .await
        .is_ok()
}

async fn send_error(event_tx: &mpsc::Sender<AgentEvent>, err: AgentError) -> bool {
    event_tx.send(AgentEvent::Error(err)).await.is_ok()
}

async fn persist_boundary(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) {
    if let Err(err) = session_runtime.persist(session) {
        let _ = send_error(
            event_tx,
            AgentError::Other(format!("session persistence failed: {err}")),
        )
        .await;
    }
}

async fn persist_required(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if let Err(err) = session_runtime.persist(session) {
        let err = AgentError::Other(format!("session persistence failed: {err}"));
        let _ = send_error(event_tx, err.clone()).await;
        return Err(err);
    }
    Ok(())
}
