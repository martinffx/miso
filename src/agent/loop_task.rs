use crate::agent::projection::prompt_projection_for_pending_call_with_instructions;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::types::{CallSettings, ItemId, Session, ToolItemStatus};
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
use crate::tool::{
    ResolvedPath, Scheduler, SchedulerEvent, ToolArguments, ToolCatalog, ToolFailure,
    ToolInvocation, WorkspaceResolver,
};
use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::pin::Pin;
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
    let mut tool_calls = ToolCallAssembly::new(workspace_root)?;
    let mut scheduler = Scheduler::new();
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
                &mut scheduler,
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
            if !scheduler.is_idle() {
                tokio::select! {
                    biased;
                    cmd = command_rx.recv() => {
                        let Some(cmd) = cmd else {
                            shutdown_without_stream(&mut session, &mut session_runtime, &event_tx).await?;
                            break;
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
                            &mut scheduler,
                        ).await? {
                            IdleAction::Continue => {}
                            IdleAction::Shutdown => break,
                        }
                    }
                    scheduler_event = scheduler.next_event() => {
                        if !handle_scheduler_event(
                            &mut session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut allow_startup_call,
                            scheduler_event,
                        ).await {
                            return Ok(());
                        }
                    }
                }
                continue;
            }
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
                &mut scheduler,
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
                    &mut scheduler,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => active_stream = None,
                    StreamCommandAction::Shutdown => return Ok(()),
                }
            }
            maybe_event = stream.next() => {
                match handle_stream_event(&mut session, &mut session_runtime, maybe_event, &event_tx, &mut allow_startup_call, &mut tool_calls, &mut scheduler).await {
                    StreamEventAction::Continue => {}
                    StreamEventAction::DropStream => active_stream = None,
                    StreamEventAction::Shutdown => break,
                }
            }
            scheduler_event = scheduler.next_event(), if !scheduler.is_idle() => {
                if !handle_scheduler_event(
                    &mut session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut allow_startup_call,
                    scheduler_event,
                ).await {
                    return Ok(());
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
    scheduler: &mut Scheduler,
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
                        scheduler.cancel();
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
                        scheduler.cancel();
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
                        scheduler.cancel();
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
                        scheduler.cancel();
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
                        scheduler.cancel();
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
    scheduler: &mut Scheduler,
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
                scheduler.cancel();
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
            scheduler.cancel();
            shutdown_without_stream(session, session_runtime, event_tx).await?;
            Ok(IdleAction::Shutdown)
        }
        Command::NewSession => {
            scheduler.cancel();
            let _ = session.cancel_running_tool_items();
            session.interrupt_assistant_turn();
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
        Command::SwitchSession(session_id) => {
            scheduler.cancel();
            let _ = session.cancel_running_tool_items();
            session.interrupt_assistant_turn();
            match session_runtime.switch_to(session_id) {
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
            }
        }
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
    scheduler: &mut Scheduler,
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
            scheduler.cancel();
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
            scheduler.cancel();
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
            scheduler.cancel();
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
            scheduler.cancel();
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
            scheduler.cancel();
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

async fn handle_scheduler_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    allow_startup_call: &mut bool,
    event: Option<SchedulerEvent>,
) -> bool {
    match event {
        Some(SchedulerEvent::Started { item_id, .. }) => {
            if session.tool_item_status(item_id) == Some(ToolItemStatus::Pending) {
                if session.start_provider_tool_item(item_id).is_err()
                    || persist_required(session_runtime, session, event_tx)
                        .await
                        .is_err()
                {
                    return false;
                }
                if !send_snapshot(event_tx, session).await {
                    return false;
                }
            }
            scheduler.acknowledge_started(item_id)
        }
        Some(SchedulerEvent::Finished {
            item_id, result, ..
        }) => {
            if matches!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Pending | ToolItemStatus::Running)
            ) {
                let (status, output) = match result {
                    Ok(output) => (ToolItemStatus::Completed, output),
                    Err(failure) => (
                        ToolItemStatus::Failed,
                        format!("Error [{}]: tool execution failed.", failure.code()),
                    ),
                };
                if session
                    .finish_provider_tool_item(item_id, status, output)
                    .is_err()
                {
                    return false;
                }
                if session.has_pending_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    *allow_startup_call = true;
                }
                if persist_required(session_runtime, session, event_tx)
                    .await
                    .is_err()
                {
                    return false;
                }
                return send_snapshot(event_tx, session).await;
            }
            true
        }
        None => true,
    }
}

async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
    allow_startup_call: &mut bool,
    tool_calls: &mut ToolCallAssembly,
    scheduler: &mut Scheduler,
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
        Some(ProviderEvent::ReasoningTextDelta { .. }) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            accept_submitting_turn_on_first_provider_event(session);
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            accept_submitting_turn_on_first_provider_event(session);
            tool_calls.start(session, item_id, call_id, name);
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session);
            if let Err(error) = tool_calls.append_delta(session, &item_id, delta) {
                if !send_error(event_tx, AgentError::Other(error)).await {
                    return StreamEventAction::Shutdown;
                }
            } else {
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return StreamEventAction::Shutdown;
                }
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            accept_submitting_turn_on_first_provider_event(session);
            match tool_calls.complete(session, &item_id, arguments) {
                Ok(invocation) => {
                    if persist_required(session_runtime, session, event_tx)
                        .await
                        .is_err()
                    {
                        return StreamEventAction::Shutdown;
                    }
                    if let Some(invocation) = invocation {
                        scheduler.admit(invocation);
                    }
                }
                Err(error) => {
                    if !send_error(event_tx, AgentError::Other(error)).await {
                        return StreamEventAction::Shutdown;
                    }
                }
            }
            if !send_snapshot(event_tx, session).await {
                return StreamEventAction::Shutdown;
            }
            StreamEventAction::Continue
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            accept_submitting_turn_on_first_provider_event(session);
            let had_tool_calls = tool_calls.has_calls();
            tool_calls.fail_incomplete(session);
            tool_calls.clear();
            if session.has_open_tool_item() || had_tool_calls {
                let _ = session.await_tool_response();
                if session.has_pending_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    *allow_startup_call = true;
                }
            } else {
                let _ = session.finalize_assistant_turn();
                *allow_startup_call = session.has_pending_user_turn();
            }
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
            scheduler.cancel();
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
            scheduler.cancel();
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

struct ToolCallAssembly {
    catalog: ToolCatalog,
    workspace_root: PathBuf,
    workspace: Option<WorkspaceResolver>,
    item_ids: HashMap<String, ItemId>,
    call_ids: HashMap<String, ItemId>,
    arguments: HashMap<String, String>,
    completed: HashSet<String>,
    sequences: HashMap<String, usize>,
    next_sequence: usize,
}

impl ToolCallAssembly {
    fn new(workspace_root: PathBuf) -> Result<Self, AgentError> {
        Ok(Self {
            catalog: ToolCatalog::new().map_err(|error| AgentError::Config(error.to_string()))?,
            workspace_root,
            workspace: None,
            item_ids: HashMap::new(),
            call_ids: HashMap::new(),
            arguments: HashMap::new(),
            completed: HashSet::new(),
            sequences: HashMap::new(),
            next_sequence: 0,
        })
    }

    fn has_calls(&self) -> bool {
        !self.item_ids.is_empty()
    }

    fn clear(&mut self) {
        self.item_ids.clear();
        self.call_ids.clear();
        self.arguments.clear();
        self.completed.clear();
        self.sequences.clear();
        self.next_sequence = 0;
    }

    fn start(&mut self, session: &mut Session, item_id: String, call_id: String, name: String) {
        if let Some(tool_item_id) = self
            .item_ids
            .get(&item_id)
            .copied()
            .or_else(|| self.call_ids.get(&call_id).copied())
        {
            let _ = session.finish_provider_tool_item(
                tool_item_id,
                ToolItemStatus::Failed,
                "Error [invalid_arguments]: duplicate provider tool correlation.",
            );
            self.completed.insert(item_id);
            return;
        }

        if let Ok(tool_item_id) = session.append_provider_tool_call(&item_id, &call_id, name, "") {
            self.item_ids.insert(item_id.clone(), tool_item_id);
            self.call_ids.insert(call_id, tool_item_id);
            self.sequences.insert(item_id, self.next_sequence);
            self.next_sequence += 1;
        }
    }

    fn append_delta(
        &mut self,
        session: &mut Session,
        item_id: &str,
        delta: String,
    ) -> Result<(), String> {
        let Some(_) = self.item_ids.get(item_id) else {
            return Err(format!(
                "provider protocol error: orphan tool arguments delta '{item_id}'"
            ));
        };
        if self.completed.contains(item_id) {
            return Ok(());
        }
        let arguments = self.arguments.entry(item_id.to_string()).or_default();
        arguments.push_str(&delta);
        session
            .set_provider_tool_item_input_by_provider_item_id(item_id, arguments.as_str())
            .map(|_| ())
            .map_err(|_| {
                format!("provider protocol error: invalid tool arguments delta '{item_id}'")
            })
    }

    fn complete(
        &mut self,
        session: &mut Session,
        item_id: &str,
        arguments: String,
    ) -> Result<Option<ToolInvocation>, String> {
        let Some(tool_item_id) = self.item_ids.get(item_id).copied() else {
            return Err(format!(
                "provider protocol error: orphan tool arguments completion '{item_id}'"
            ));
        };
        if !self.completed.insert(item_id.to_string()) {
            if self
                .arguments
                .get(item_id)
                .is_some_and(|first| first == &arguments)
            {
                return Ok(None);
            }
            let _ = session.finish_provider_tool_item(
                tool_item_id,
                ToolItemStatus::Failed,
                "Error [invalid_arguments]: conflicting provider tool arguments completion.",
            );
            return Ok(None);
        }

        self.arguments
            .insert(item_id.to_string(), arguments.clone());
        if session
            .set_provider_tool_item_input_by_provider_item_id(item_id, arguments.clone())
            .is_err()
        {
            return Err(format!(
                "provider protocol error: invalid tool arguments completion '{item_id}'"
            ));
        }

        let Some(tool) = session.provider_tool_item(tool_item_id) else {
            return Err(format!(
                "provider protocol error: missing tool item '{item_id}'"
            ));
        };
        let result = serde_json::from_str(&arguments)
            .map_err(|_| ToolFailure::InvalidArguments)
            .and_then(|value| self.catalog.validate(tool.name(), &value))
            .and_then(|arguments| self.resolve(&arguments));
        match result {
            Ok((arguments, path)) => Ok(Some(ToolInvocation::new(
                *self
                    .sequences
                    .get(item_id)
                    .expect("started calls have a sequence"),
                tool_item_id,
                arguments,
                path,
            ))),
            Err(failure) => {
                let _ = session.finish_provider_tool_item(
                    tool_item_id,
                    ToolItemStatus::Failed,
                    format!("Error [{}]: invalid tool arguments.", failure.code()),
                );
                Ok(None)
            }
        }
    }

    fn fail_incomplete(&mut self, session: &mut Session) {
        for (provider_item_id, tool_item_id) in &self.item_ids {
            if self.completed.insert(provider_item_id.clone()) {
                let _ = session.finish_provider_tool_item(
                    *tool_item_id,
                    ToolItemStatus::Failed,
                    "Error [invalid_arguments]: incomplete provider tool call.",
                );
            }
        }
    }

    fn resolve(
        &mut self,
        arguments: &ToolArguments,
    ) -> Result<(ToolArguments, ResolvedPath), ToolFailure> {
        let path = match arguments {
            ToolArguments::Read(arguments) => &arguments.path,
            ToolArguments::Write(arguments) => &arguments.path,
            ToolArguments::Edit(arguments) => &arguments.path,
        };
        if self.workspace.is_none() {
            self.workspace = Some(WorkspaceResolver::new(&self.workspace_root)?);
        }
        self.workspace
            .as_ref()
            .expect("workspace was just initialized")
            .resolve(path)
            .map(|path| (arguments.clone(), path))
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
