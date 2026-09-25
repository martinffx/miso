use crate::agent::file_reference::parse_file_references;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::projection::prompt_projection_for_pending_call_with_instructions;
use crate::agent::protocol::{
    AgentError, AgentEvent, ApprovalBatch, ApprovalCall, ApprovalDecision, Command, SubmissionId,
};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::shell::{
    ShellErrorCode, ShellResult, authority_path_display, parse_shell_input, resolved_shell,
};
use crate::agent::types::{
    CallSettings, ItemId, Session, ToolItemStatus, Turn, UserMessage, UserTurnStatus,
};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
use crate::tool::{
    CompletionOutcome, ResolvedPath, Scheduler, SchedulerEvent, ToolArguments, ToolCatalog,
    ToolFailure, ToolInvocation, WorkspaceResolver,
};
use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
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
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    agent_task_with_modes_and_shell(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        workspace_root,
        resolved_shell(),
        tool_limits,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_shell<P: Provider>(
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
    shell: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    if prompt_modes.get(&initial_mode_id).is_none() {
        return Err(AgentError::Config(format!(
            "unsupported mode '{initial_mode_id}'"
        )));
    }
    let mut session = initial_session;
    let mut tool_calls = None;
    let max_concurrency = NonZeroUsize::new(tool_limits.concurrent_tools).ok_or_else(|| {
        AgentError::Config("tools.limits.concurrent_tools must be greater than zero".to_string())
    })?;
    let mut scheduler = Scheduler::with_max_concurrency(max_concurrency);
    let mut materialization = None;
    let mut calls_this_turn = 0;
    let mut interrupt_after_tools_settle = false;
    let mut runtime_settings = initial_settings;
    let mut active_mode_id = initial_mode_id;
    session.replace_settings(runtime_settings.clone());
    let mut allow_startup_call = has_user_turn_provider_start(&session);
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    if (!session.turns().is_empty() || !session.pending_restorations().is_empty())
        && !send_snapshot(&event_tx, &session).await
    {
        shutdown_active_work(
            &mut session,
            &mut session_runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup_call,
        )
        .await?;
        return Ok(());
    }
    if !send_restored_user_turns(&event_tx, &session).await {
        return Ok(());
    }
    if !prepare_activated_session(
        &mut session,
        &mut session_runtime,
        &event_tx,
        &mut scheduler,
        &mut materialization,
        &workspace_root,
        &tool_limits,
        &mut allow_startup_call,
    )
    .await?
    {
        shutdown_active_work(
            &mut session,
            &mut session_runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup_call,
        )
        .await?;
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
                &mut materialization,
                &workspace_root,
                &tool_limits,
            )
            .await?
            {
                StartupAction::Started {
                    stream,
                    tool_names,
                    continuation_start,
                } => {
                    if !continuation_start {
                        calls_this_turn = 0;
                    }
                    tool_calls = Some(ToolCallAssembly::new(
                        workspace_root.clone(),
                        shell.clone(),
                        tool_names,
                        tool_limits.clone(),
                        calls_this_turn,
                    )?);
                    active_stream = Some(stream);
                }
                StartupAction::Aborted => {}
                StartupAction::Shutdown => {
                    shutdown_active_work(
                        &mut session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    return Ok(());
                }
            }
            continue;
        }

        if active_stream.is_none() {
            if !scheduler.is_idle() {
                tokio::select! {
                    biased;
                    _ = event_tx.closed() => {
                        shutdown_active_work(
                            &mut session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        return Ok(());
                    }
                    cmd = command_rx.recv() => {
                        let Some(cmd) = cmd else {
                            shutdown_active_work(
                                &mut session,
                                &mut session_runtime,
                                &event_tx,
                                &mut scheduler,
                                &mut materialization,
                                &mut allow_startup_call,
                            ).await?;
                            return Ok(());
                        };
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
                            &mut materialization,
                            &workspace_root,
                            &tool_limits,
                            &mut tool_calls,
                        ).await? {
                            IdleAction::Continue => {}
                            IdleAction::Shutdown => {
                                shutdown_active_work(
                                    &mut session,
                                    &mut session_runtime,
                                    &event_tx,
                                    &mut scheduler,
                                    &mut materialization,
                                    &mut allow_startup_call,
                                ).await?;
                                break;
                            },
                        }
                        if scheduler.is_idle() {
                            interrupt_after_tools_settle = false;
                        }
                    }
                    scheduler_event = scheduler.next_event() => {
                        if !handle_scheduler_event(
                            &mut session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                            scheduler_event,
                            true,
                        ).await? {
                            cancel_and_drain_scheduler(
                                &mut session,
                                &mut session_runtime,
                                &event_tx,
                                &mut scheduler,
                                &mut materialization,
                                &mut allow_startup_call,
                            ).await?;
                            shutdown_without_stream(
                                &mut session,
                                &mut session_runtime,
                                &event_tx,
                            ).await?;
                            return Ok(());
                        }
                        if interrupt_after_tools_settle && scheduler.is_idle() {
                            session.interrupt_assistant_turn();
                            allow_startup_call = session.has_ready_user_turn();
                            interrupt_after_tools_settle = false;
                            persist_required(&mut session_runtime, &session, &event_tx).await?;
                            if !send_snapshot(&event_tx, &session).await {
                                return Ok(());
                            }
                        }
                    }
                }
                continue;
            }
            let cmd = tokio::select! {
                biased;
                _ = event_tx.closed() => {
                    shutdown_active_work(
                        &mut session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    ).await?;
                    return Ok(());
                }
                cmd = command_rx.recv() => cmd,
            };
            let cmd = match cmd {
                Some(cmd) => cmd,
                None => {
                    shutdown_active_work(
                        &mut session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    return Ok(());
                }
            };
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
                &mut materialization,
                &workspace_root,
                &tool_limits,
                &mut tool_calls,
            )
            .await?
            {
                IdleAction::Continue => {}
                IdleAction::Shutdown => {
                    shutdown_active_work(
                        &mut session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    break;
                }
            }
            if scheduler.is_idle() {
                interrupt_after_tools_settle = false;
            }
            continue;
        }

        let stream = active_stream.as_mut().expect("active stream must exist");
        tokio::select! {
            biased;
            _ = event_tx.closed() => {
                shutdown_active_work(
                    &mut session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow_startup_call,
                ).await?;
                return Ok(());
            }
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
                    &mut materialization,
                    &workspace_root,
                    &tool_limits,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => {
                        interrupt_after_tools_settle = false;
                        tool_calls = None;
                        active_stream = None;
                    }
                    StreamCommandAction::Shutdown { emit_snapshot } => {
                        shutdown_active_work(
                            &mut session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        if emit_snapshot {
                            let _ = send_snapshot(&event_tx, &session).await;
                        }
                        return Ok(());
                    },
                }
            }
            maybe_event = stream.next() => {
                match handle_stream_event(&mut session, &mut session_runtime, maybe_event, &event_tx, &mut allow_startup_call, tool_calls.as_mut().expect("active stream has tool assembly"), &mut scheduler, &mut materialization, &mut interrupt_after_tools_settle).await? {
                    StreamEventAction::Continue => {}
                    StreamEventAction::DropStream => {
                        calls_this_turn = tool_calls
                            .as_ref()
                            .map_or(calls_this_turn, ToolCallAssembly::calls_seen);
                        active_stream = None;
                    }
                    StreamEventAction::Shutdown => {
                        shutdown_active_work(
                            &mut session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        break;
                    },
                }
            }
            scheduler_event = scheduler.next_event(), if !scheduler.is_idle() => {
                if !handle_scheduler_event(
                    &mut session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow_startup_call,
                    scheduler_event,
                    true,
                ).await? {
                    shutdown_active_work(
                        &mut session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    ).await?;
                    return Ok(());
                }
                if interrupt_after_tools_settle && scheduler.is_idle() {
                    session.interrupt_assistant_turn();
                    allow_startup_call = session.has_ready_user_turn();
                    interrupt_after_tools_settle = false;
                    persist_required(&mut session_runtime, &session, &event_tx).await?;
                    if !send_snapshot(&event_tx, &session).await {
                        return Ok(());
                    }
                }
            }
        }
    }

    Ok(())
}

enum StartupAction {
    Started {
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tool_names: Vec<String>,
        continuation_start: bool,
    },
    Aborted,
    Shutdown,
}

// Recovered Pending input has never been submitted, so it can still accumulate
// input while preparation runs. Ready snapshots from earlier submissions stay closed.
#[allow(clippy::too_many_arguments)]
async fn prepare_activated_session(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
) -> Result<bool, AgentError> {
    *allow_startup_call = has_user_turn_provider_start(session);
    let Some(turn_id) = session.pending_user_turn_id() else {
        return Ok(true);
    };
    session.open_accumulation_turn_id = Some(turn_id);
    let has_file_references = session.turns().iter().any(|turn| match turn {
        Turn::User(user) if user.id == turn_id => user
            .items
            .iter()
            .any(|item| !parse_file_references(&item.text).is_empty()),
        _ => false,
    });
    let rejection = prepare_user_turn(
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        workspace_root,
        tool_limits,
        allow_startup_call,
        turn_id,
        has_file_references,
    )
    .await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(false);
    }
    if let Some(event) = rejection {
        return Ok(event_tx.send(event).await.is_ok());
    }
    Ok(true)
}

fn append_pending_user_turn(
    session: &mut Session,
    message: UserMessage,
) -> Result<crate::agent::types::TurnId, AgentError> {
    let turn_id = if let Some(turn_id) = session.open_accumulation_turn_id() {
        let invalidates_ready = !parse_file_references(&message.content).is_empty()
            && session.turns().iter().any(|turn| {
                matches!(turn, Turn::User(user) if user.id == turn_id && user.status() == UserTurnStatus::Ready)
            });
        session
            .append_to_user_turn(turn_id, message)
            .map_err(map_user_turn_update_error)?;
        if invalidates_ready {
            session
                .start_user_turn_materialization(turn_id)
                .map_err(map_user_turn_update_error)?;
        }
        turn_id
    } else {
        session.create_pending_user_turn(message)
    };
    Ok(turn_id)
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_user_message(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
    submission_id: SubmissionId,
    message: UserMessage,
) -> Result<bool, AgentError> {
    let previous = session.clone();
    let turn_id = append_pending_user_turn(session, message)?;
    if let Err(error) = session_runtime.persist(session) {
        *session = previous;
        let error = AgentError::Other(format!("session persistence failed: {error}"));
        let _ = event_tx
            .send(AgentEvent::SubmissionFailed {
                submission_id,
                error: error.clone(),
            })
            .await;
        return Err(error);
    }
    if event_tx
        .send(AgentEvent::SubmissionAccepted { submission_id })
        .await
        .is_err()
    {
        return Ok(false);
    }

    let has_file_references = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(
                user.items
                    .last()
                    .is_some_and(|item| !parse_file_references(&item.text).is_empty()),
            ),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
        .ok_or_else(|| AgentError::Other("enqueued user turn is missing".to_string()))?;
    let rejection = prepare_user_turn(
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        workspace_root,
        tool_limits,
        allow_startup_call,
        turn_id,
        has_file_references,
    )
    .await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(false);
    }
    if let Some(event) = rejection
        && event_tx.send(event).await.is_err()
    {
        return Ok(false);
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
async fn prepare_user_turn(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
    turn_id: crate::agent::types::TurnId,
    has_file_references: bool,
) -> Result<Option<AgentEvent>, AgentError> {
    let status = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(user.status),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
        .ok_or_else(|| AgentError::Other("preparing user turn is missing".to_string()))?;
    if !has_file_references {
        if status == UserTurnStatus::Pending {
            session
                .mark_user_turn_ready(turn_id)
                .map_err(map_user_turn_update_error)?;
        }
        persist_required(session_runtime, session, event_tx).await?;
        *allow_startup_call = has_user_turn_provider_start(session);
        return Ok(None);
    }
    if materialization
        .as_ref()
        .is_none_or(|coordinator| coordinator.turn_id() != turn_id)
    {
        *materialization = Some(MaterializationCoordinator::new(turn_id));
    }
    let resolver = WorkspaceResolver::new(workspace_root).map_err(|failure| {
        AgentError::Other(format!(
            "file reference workspace initialization failed: {}",
            failure.code()
        ))
    })?;
    let turn = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(user),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
        .ok_or_else(|| AgentError::Other("materializing user turn is missing".to_string()))?;
    let update = materialization
        .as_mut()
        .expect("materialization coordinator was initialized")
        .prepare(turn, &resolver, tool_limits);
    for invocation in update.invocations {
        scheduler
            .admit_user_materialization(invocation)
            .map_err(|_| {
                AgentError::Other("file reference materialization must use read tools".to_string())
            })?;
    }
    let rejection = match update.outcome {
        Some(MaterializationOutcome::Ready(snapshots)) if snapshots.is_empty() => {
            if matches!(
                status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            ) {
                session
                    .mark_user_turn_ready(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            None
        }
        Some(MaterializationOutcome::Ready(snapshots)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            apply_materialization_outcome(
                session,
                materialization,
                turn_id,
                MaterializationOutcome::Ready(snapshots),
            )?
        }
        Some(MaterializationOutcome::Rejected(failures)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            apply_materialization_outcome(
                session,
                materialization,
                turn_id,
                MaterializationOutcome::Rejected(failures),
            )?
        }
        Some(MaterializationOutcome::Cancelled) | None => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            None
        }
    };
    persist_required(session_runtime, session, event_tx).await?;
    *allow_startup_call = has_user_turn_provider_start(session);
    Ok(rejection)
}

fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(map_user_turn_update_error)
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
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
) -> Result<StartupAction, AgentError> {
    let continuation_start = session.has_assistant_continuation_ready();

    if !continuation_start && !session.has_submitting_user_turn() {
        session.select_ready_user_turns();
        persist_required(session_runtime, session, event_tx).await?;
        if !send_snapshot(event_tx, session).await {
            return Ok(StartupAction::Shutdown);
        }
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
            _ = event_tx.closed() => return Ok(StartupAction::Shutdown),
            cmd = command_rx.recv() => {
                match cmd {
                    Some(Command::Enqueue { submission_id, message }) => {
                        if !enqueue_user_message(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            workspace_root,
                            tool_limits,
                            allow_startup_call,
                            submission_id,
                            message,
                        ).await? {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::AcknowledgeRestoration { session_id, turn_ids }) => {
                        acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids).await;
                    }
                    Some(
                        Command::ToolResponse { .. }
                        | Command::ToolApproval { .. }
                        | Command::ExecuteApprovedTools,
                    ) => {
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
                        restore_cancelled_materialization(session, session_runtime, event_tx, materialization).await?;
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                            *allow_startup_call = session.has_ready_user_turn();
                        } else {
                            revert_submitting_user_turns(session)?;
                            *allow_startup_call = false;
                        }
                        persist_boundary(session_runtime, session, event_tx).await;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::Shutdown) => return Ok(StartupAction::Shutdown),
                    Some(Command::NewSession) => {
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session)?;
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
                        let mut prepared_runtime = session_runtime.clone();
                        let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                            Ok(prepared_recovery) => prepared_recovery,
                            Err(err) => {
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                continue;
                            }
                        };
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session)?;
                        }
                        if !session.turns().is_empty() {
                            persist_required(session_runtime, session, event_tx).await?;
                        }
                        let mut next_session = prepared_runtime
                            .activate_switch(prepared_recovery)
                            .map_err(|err| AgentError::Other(err.to_string()))?;
                        next_session.replace_settings(runtime_settings.clone());
                        *session_runtime = prepared_runtime;
                        *session = next_session;
                        *allow_startup_call = has_user_turn_provider_start(session);
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        if !send_restored_user_turns(event_tx, session).await
                            || !prepare_activated_session(
                                session, session_runtime, event_tx, scheduler, materialization,
                                workspace_root, tool_limits, allow_startup_call,
                            ).await?
                        {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    None => return Ok(StartupAction::Shutdown),
                }
            }
            stream = &mut startup => {
                if continuation_start {
                    let _ = session.resume_assistant_continuation();
                }
                return Ok(StartupAction::Started {
                    stream,
                    tool_names: startup_prompt.tool_names(),
                    continuation_start,
                });
            }
            scheduler_event = scheduler.next_event(), if !scheduler.is_idle() => {
                if !handle_scheduler_event(
                    session, session_runtime, event_tx, scheduler, materialization,
                    allow_startup_call, scheduler_event, true,
                ).await? {
                    return Ok(StartupAction::Shutdown);
                }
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
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
    tool_calls: &mut Option<ToolCallAssembly>,
) -> Result<IdleAction, AgentError> {
    match cmd {
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => {
            acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids)
                .await;
            Ok(IdleAction::Continue)
        }
        Command::Enqueue {
            submission_id,
            message,
        } => {
            if !enqueue_user_message(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                workspace_root,
                tool_limits,
                allow_startup_call,
                submission_id,
                message,
            )
            .await?
            {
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

            if session.has_ready_user_turn() && !session.has_open_tool_item() {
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
        Command::ToolApproval {
            tool_item_id,
            approved,
        } => {
            let mut prepared_session = session.clone();
            let mut prepared_runtime = session_runtime.clone();
            let result = if approved {
                prepared_session.approve_provider_shell_call(tool_item_id)
            } else {
                prepared_session
                    .settle_provider_shell_call(tool_item_id, ShellResult::denied("denied by user"))
            };
            if let Err(err) = result {
                if !send_error(event_tx, map_tool_item_update_error(err)).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            }
            if persist_required(&mut prepared_runtime, &prepared_session, event_tx)
                .await
                .is_err()
            {
                return Ok(IdleAction::Continue);
            }
            *session = prepared_session;
            *session_runtime = prepared_runtime;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_approval_batch(
                event_tx,
                tool_calls
                    .as_ref()
                    .and_then(|calls| calls.approval_batch(session)),
            )
            .await
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ExecuteApprovedTools => {
            let Some(tool_calls) = tool_calls.as_mut() else {
                if !send_error(
                    event_tx,
                    AgentError::Other("no shell approval batch".to_string()),
                )
                .await
                {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            };
            match tool_calls.execute_approved(session) {
                Ok(()) => {
                    if !send_approval_batch(event_tx, None).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    for invocation in tool_calls.take_admissible() {
                        scheduler.admit(invocation);
                    }
                    persist_boundary(session_runtime, session, event_tx).await;
                    if session.has_ready_user_turn() && !session.has_open_tool_item() {
                        session.interrupt_assistant_turn();
                        *allow_startup_call = true;
                    } else if session.has_assistant_continuation_ready() {
                        *allow_startup_call = true;
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
                Err(error) => {
                    if !send_error(event_tx, AgentError::Other(error)).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::Cancel => {
            let had_materialization = restore_cancelled_materialization(
                session,
                session_runtime,
                event_tx,
                materialization,
            )
            .await?;
            if session.has_active_assistant_turn() || had_materialization {
                cancel_and_drain_scheduler(
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    allow_startup_call,
                )
                .await?;
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return Ok(IdleAction::Shutdown);
                }
                if !send_approval_batch(event_tx, None).await {
                    return Ok(IdleAction::Shutdown);
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::Shutdown => Ok(IdleAction::Shutdown),
        Command::NewSession => {
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            if !session.turns().is_empty() {
                persist_required(session_runtime, session, event_tx).await?;
            }
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_approval_batch(event_tx, None).await {
                return Ok(IdleAction::Shutdown);
            }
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
            let mut prepared_runtime = session_runtime.clone();
            let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                Ok(prepared_recovery) => prepared_recovery,
                Err(err) => {
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    return Ok(IdleAction::Continue);
                }
            };
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            if !session.turns().is_empty() {
                persist_required(session_runtime, session, event_tx).await?;
            }
            let mut next_session = prepared_runtime
                .activate_switch(prepared_recovery)
                .map_err(|err| AgentError::Other(err.to_string()))?;
            next_session.replace_settings(runtime_settings.clone());
            *session_runtime = prepared_runtime;
            *session = next_session;
            *allow_startup_call = has_user_turn_provider_start(session);
            if !send_approval_batch(event_tx, None).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_restored_user_turns(event_tx, session).await
                || !prepare_activated_session(
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    workspace_root,
                    tool_limits,
                    allow_startup_call,
                )
                .await?
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
    }
}

enum StreamCommandAction {
    Continue,
    DropStream,
    Shutdown { emit_snapshot: bool },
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
    materialization: &mut Option<MaterializationCoordinator>,
    workspace_root: &std::path::Path,
    tool_limits: &ToolLimits,
) -> Result<StreamCommandAction, AgentError> {
    match cmd {
        Some(Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        }) => {
            acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids)
                .await;
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Enqueue {
            submission_id,
            message,
        }) => {
            if !enqueue_user_message(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                workspace_root,
                tool_limits,
                allow_startup_call,
                submission_id,
                message,
            )
            .await?
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(
            Command::ToolResponse { .. }
            | Command::ToolApproval { .. }
            | Command::ExecuteApprovedTools,
        ) => {
            if !send_error(
                event_tx,
                AgentError::Other("tool responses require a paused assistant turn".to_string()),
            )
            .await
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Cancel) => {
            restore_cancelled_materialization(session, session_runtime, event_tx, materialization)
                .await?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
                *allow_startup_call = false;
            } else {
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::Shutdown) => Ok(StreamCommandAction::Shutdown {
            emit_snapshot: true,
        }),
        Some(Command::NewSession) => {
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
            } else {
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::SetModel(model)) => {
            runtime_settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetMode(mode_id)) => {
            match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                Ok(mode_id) => {
                    if !send_mode_changed(event_tx, mode_id).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                }
                Err(err) => {
                    if !send_error(event_tx, err).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                }
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SwitchSession(session_id)) => {
            let mut prepared_runtime = session_runtime.clone();
            let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                Ok(prepared_recovery) => prepared_recovery,
                Err(err) => {
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    return Ok(StreamCommandAction::Continue);
                }
            };
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
            } else {
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            let mut next_session = prepared_runtime
                .activate_switch(prepared_recovery)
                .map_err(|err| AgentError::Other(err.to_string()))?;
            next_session.replace_settings(runtime_settings.clone());
            *session_runtime = prepared_runtime;
            *session = next_session;
            *allow_startup_call = has_user_turn_provider_start(session);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            if !send_restored_user_turns(event_tx, session).await
                || !prepare_activated_session(
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    workspace_root,
                    tool_limits,
                    allow_startup_call,
                )
                .await?
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        None => Ok(StreamCommandAction::Shutdown {
            emit_snapshot: true,
        }),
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

fn map_user_turn_update_error(err: crate::agent::types::UserTurnUpdateError) -> AgentError {
    AgentError::Other(format!("user turn update failed: {err}"))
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

fn apply_materialization_outcome(
    session: &mut Session,
    materialization: &mut Option<MaterializationCoordinator>,
    turn_id: crate::agent::types::TurnId,
    outcome: MaterializationOutcome,
) -> Result<Option<AgentEvent>, AgentError> {
    match outcome {
        MaterializationOutcome::Ready(snapshots) => {
            if !snapshots.is_empty() {
                session
                    .attach_user_turn_snapshots(turn_id, snapshots)
                    .map_err(map_user_turn_update_error)?;
            }
            Ok(None)
        }
        MaterializationOutcome::Rejected(failures) => {
            session
                .reject_user_turn(turn_id)
                .map_err(map_user_turn_update_error)?;
            *materialization = None;
            Ok(Some(restoration_event(session, failures)))
        }
        MaterializationOutcome::Cancelled => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_scheduler_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
    event: Option<SchedulerEvent>,
    emit_snapshot: bool,
) -> Result<bool, AgentError> {
    if event
        .as_ref()
        .is_some_and(SchedulerEvent::is_user_materialization)
    {
        return match event {
            Some(SchedulerEvent::Started { item_id, .. }) => {
                if !scheduler.acknowledge_started(item_id) {
                    return Err(AgentError::Other(
                        "scheduler could not acknowledge a started user read".to_string(),
                    ));
                }
                Ok(true)
            }
            Some(SchedulerEvent::Finished {
                item_id, result, ..
            }) => {
                let Some(coordinator) = materialization.as_mut() else {
                    return Ok(true);
                };
                let turn_id = coordinator.turn_id();
                let Some(outcome) = coordinator.settle(item_id, result) else {
                    return Ok(true);
                };
                let rejection =
                    apply_materialization_outcome(session, materialization, turn_id, outcome)?;
                *allow_startup_call = has_user_turn_provider_start(session);
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(false);
                }
                if let Some(event) = rejection
                    && event_tx.send(event).await.is_err()
                {
                    return Ok(false);
                }
                Ok(true)
            }
            None
            | Some(
                SchedulerEvent::Output { .. }
                | SchedulerEvent::Prepared { .. }
                | SchedulerEvent::Progress { .. },
            ) => Ok(true),
        };
    }
    match event {
        Some(SchedulerEvent::Started { item_id, .. }) => {
            if matches!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Pending | ToolItemStatus::Approved)
            ) {
                session
                    .start_provider_tool_item(item_id)
                    .map_err(map_tool_item_update_error)?;
                persist_required(session_runtime, session, event_tx).await?;
                if emit_snapshot && !send_snapshot(event_tx, session).await {
                    return Ok(false);
                }
            }
            if !scheduler.acknowledge_started(item_id) {
                return Err(AgentError::Other(
                    "scheduler could not acknowledge a started tool".to_string(),
                ));
            }
            Ok(true)
        }
        Some(SchedulerEvent::Output { item_id, chunks }) => {
            match event_tx.try_send(AgentEvent::ShellOutput {
                tool_item_id: item_id,
                chunks,
            }) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(true),
                Err(mpsc::error::TrySendError::Closed(_)) => Ok(false),
            }
        }
        Some(SchedulerEvent::Finished {
            item_id,
            result,
            outcome,
            ..
        }) => {
            if matches!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Pending | ToolItemStatus::Running)
            ) {
                match outcome {
                    CompletionOutcome::File(_) | CompletionOutcome::Tool(_) => {
                        let (status, output) = match result {
                            Ok(output) => (ToolItemStatus::Completed, output.text),
                            Err(ToolFailure::Cancelled) => (
                                ToolItemStatus::Cancelled,
                                "Error [cancelled]: tool execution cancelled.".to_string(),
                            ),
                            Err(failure) => (
                                ToolItemStatus::Failed,
                                format!("Error [{}]: tool execution failed.", failure.code()),
                            ),
                        };
                        if status != ToolItemStatus::Cancelled {
                            session
                                .finish_provider_tool_item(item_id, status, output)
                                .map_err(map_tool_item_update_error)?;
                        }
                    }
                    CompletionOutcome::Shell(result) => {
                        session
                            .settle_provider_shell_call(item_id, result)
                            .map_err(map_tool_item_update_error)?;
                    }
                }
                if session.has_ready_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    *allow_startup_call = true;
                }
                persist_required(session_runtime, session, event_tx).await?;
                return Ok(!emit_snapshot || send_snapshot(event_tx, session).await);
            }
            Ok(true)
        }
        None | Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. }) => Ok(true),
    }
}

async fn restore_cancelled_materialization(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    materialization: &mut Option<MaterializationCoordinator>,
) -> Result<bool, AgentError> {
    let Some(coordinator) = materialization.take() else {
        return Ok(false);
    };
    let turn_id = coordinator.turn_id();
    if !session.turns().iter().any(|turn| {
        matches!(turn, Turn::User(user)
        if user.id == turn_id && user.status() == UserTurnStatus::Materializing)
    }) {
        return Ok(false);
    }
    session
        .reject_user_turn(turn_id)
        .map_err(map_user_turn_update_error)?;
    persist_required(session_runtime, session, event_tx).await?;
    if send_snapshot(event_tx, session).await {
        let _ = send_restored_user_turns(event_tx, session).await;
    }
    Ok(true)
}

// A failed provider stream must not cancel the next User Turn's file reads.
async fn cancel_and_drain_provider_tools(
    session: &mut Session,
    runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup: &mut bool,
) -> Result<(), AgentError> {
    scheduler.cancel_provider_tools();
    while scheduler.has_provider_work() {
        let event = scheduler.next_event().await;
        handle_scheduler_event(
            session,
            runtime,
            event_tx,
            scheduler,
            materialization,
            allow_startup,
            event,
            false,
        )
        .await?;
    }
    session.interrupt_shell_tool_items();
    session.cancel_running_tool_items();
    persist_required(runtime, session, event_tx).await
}

async fn cancel_and_drain_scheduler(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
) -> Result<(), AgentError> {
    // Detach before draining: a completed read may still have an undelivered result.
    // Switch and shutdown retain durable Materializing text for activation recovery.
    *materialization = None;
    let had_scheduler_work = !scheduler.is_idle();
    scheduler.cancel();
    let mut first_error = None;
    while !scheduler.is_idle() {
        let event = scheduler.next_event().await;
        match handle_scheduler_event(
            session,
            session_runtime,
            event_tx,
            scheduler,
            materialization,
            allow_startup_call,
            event,
            false,
        )
        .await
        {
            Ok(_) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }

    let interrupted_shell_items = session.interrupt_shell_tool_items();
    let cancelled_open_items = session.cancel_running_tool_items();
    if (cancelled_open_items || interrupted_shell_items)
        && let Err(err) = persist_required(session_runtime, session, event_tx).await
    {
        first_error.get_or_insert(err);
    }
    if had_scheduler_work || cancelled_open_items || interrupted_shell_items {
        let _ = event_tx.try_send(AgentEvent::SessionSnapshot(session.clone()));
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
    allow_startup_call: &mut bool,
    tool_calls: &mut ToolCallAssembly,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    interrupt_after_tools_settle: &mut bool,
) -> Result<StreamEventAction, AgentError> {
    match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.append_response_text(&delta);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.append_reasoning_summary_delta(provider_id, &delta);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.start_reasoning_item(provider_id);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.complete_reasoning_item(
                reasoning.provider_id,
                reasoning.summaries,
                reasoning.content,
                reasoning.encrypted_content,
            );
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningTextDelta { .. }) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            accept_submitting_turn_on_first_provider_event(session)?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            if let Err(error) = tool_calls.start(session, item_id, call_id, name)
                && !send_error(event_tx, AgentError::Other(error)).await
            {
                return Ok(StreamEventAction::Shutdown);
            }
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = tool_calls.take_terminal_update();
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            if let Err(error) = tool_calls.append_delta(session, &item_id, delta)
                && !send_error(event_tx, AgentError::Other(error)).await
            {
                return Ok(StreamEventAction::Shutdown);
            }
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            if tool_calls.take_terminal_update() {
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            match tool_calls.complete(session, &item_id, arguments) {
                Ok(()) => {
                    persist_required(session_runtime, session, event_tx).await?;
                }
                Err(error) => {
                    if !send_error(event_tx, AgentError::Other(error)).await {
                        return Ok(StreamEventAction::Shutdown);
                    }
                }
            }
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            let _ = tool_calls.take_terminal_update();
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            let had_tool_calls = tool_calls.has_calls();
            let overflowed = tool_calls.overflowed();
            tool_calls.fail_incomplete(session);
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            if overflowed {
                let _ = session.await_tool_response();
                if session.has_open_tool_item() {
                    *interrupt_after_tools_settle = true;
                    *allow_startup_call = false;
                } else {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = session.has_ready_user_turn();
                }
            } else if session.has_open_tool_item() || had_tool_calls {
                let _ = session.await_tool_response();
                if session.has_ready_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    *allow_startup_call = true;
                }
            } else {
                let _ = session.finalize_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_approval_batch(event_tx, tool_calls.approval_batch(session)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
        Some(ProviderEvent::Error(err)) => {
            tool_calls.fail_incomplete(session);
            if session.has_submitting_user_turn() && !session.is_in_flight() {
                revert_submitting_user_turns(session)?;
                *allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                if !send_error(event_tx, AgentError::Provider(err)).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream);
            }
            cancel_and_drain_provider_tools(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_error(event_tx, AgentError::Provider(err)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
        None => {
            tool_calls.fail_incomplete(session);
            if session.has_submitting_user_turn() && !session.is_in_flight() {
                revert_submitting_user_turns(session)?;
                *allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream);
            }
            cancel_and_drain_provider_tools(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
    }
}

struct ToolCallAssembly {
    catalog: ToolCatalog,
    allowed_tool_names: HashSet<String>,
    limits: ToolLimits,
    calls_seen: usize,
    workspace_root: PathBuf,
    shell: PathBuf,
    workspace: Option<WorkspaceResolver>,
    item_ids: HashMap<String, ItemId>,
    call_ids: HashMap<String, ItemId>,
    arguments: HashMap<String, String>,
    completed: HashSet<String>,
    ineligible: HashSet<String>,
    sequences: HashMap<String, usize>,
    next_sequence: usize,
    next_admission: usize,
    ready: HashMap<usize, ToolInvocation>,
    shell_inputs: HashMap<usize, (ItemId, crate::agent::shell::ShellInput)>,
    terminal: HashSet<usize>,
    terminal_update: bool,
    overflowed: bool,
}

impl ToolCallAssembly {
    fn new(
        workspace_root: PathBuf,
        shell: PathBuf,
        allowed_tool_names: Vec<String>,
        limits: ToolLimits,
        calls_seen: usize,
    ) -> Result<Self, AgentError> {
        Ok(Self {
            catalog: ToolCatalog::new().map_err(|error| AgentError::Config(error.to_string()))?,
            allowed_tool_names: allowed_tool_names.into_iter().collect(),
            limits,
            calls_seen,
            workspace_root,
            shell,
            workspace: None,
            item_ids: HashMap::new(),
            call_ids: HashMap::new(),
            arguments: HashMap::new(),
            completed: HashSet::new(),
            ineligible: HashSet::new(),
            sequences: HashMap::new(),
            next_sequence: 0,
            next_admission: 0,
            ready: HashMap::new(),
            shell_inputs: HashMap::new(),
            terminal: HashSet::new(),
            terminal_update: false,
            overflowed: false,
        })
    }

    fn has_calls(&self) -> bool {
        !self.item_ids.is_empty()
    }

    fn calls_seen(&self) -> usize {
        self.calls_seen
    }

    fn overflowed(&self) -> bool {
        self.overflowed
    }

    fn start(
        &mut self,
        session: &mut Session,
        item_id: String,
        call_id: String,
        name: String,
    ) -> Result<(), String> {
        if let Some(tool_item_id) = self
            .item_ids
            .get(&item_id)
            .copied()
            .or_else(|| self.call_ids.get(&call_id).copied())
        {
            let provider_item_id = self
                .item_ids
                .iter()
                .find_map(|(provider_item_id, id)| {
                    (*id == tool_item_id).then_some(provider_item_id.clone())
                })
                .expect("correlated provider tool item exists");
            if !self.completed.contains(&provider_item_id) {
                if session
                    .provider_tool_item(tool_item_id)
                    .is_some_and(|tool| tool.name() == "shell")
                {
                    let _ = session.settle_provider_shell_call(
                        tool_item_id,
                        ShellResult::error(
                            ShellErrorCode::InvalidArguments,
                            "duplicate provider tool correlation",
                        ),
                    );
                } else {
                    let _ = session.finish_provider_tool_item(
                        tool_item_id,
                        ToolItemStatus::Failed,
                        "Error [invalid_arguments]: duplicate provider tool correlation.",
                    );
                }
                self.completed.insert(provider_item_id.clone());
                self.mark_terminal_for_item(&provider_item_id);
            }
            return Err("provider protocol error: duplicate provider tool correlation".to_string());
        }

        if self.calls_seen >= self.limits.calls_per_turn {
            self.overflowed = true;
            return Err("provider protocol error: provider tool call limit exceeded".to_string());
        }

        let eligible = self.allowed_tool_names.contains(&name);
        if let Ok(tool_item_id) = session.append_provider_tool_call(&item_id, &call_id, name, "") {
            let sequence = self.next_sequence;
            self.item_ids.insert(item_id.clone(), tool_item_id);
            self.call_ids.insert(call_id, tool_item_id);
            self.sequences.insert(item_id.clone(), sequence);
            self.next_sequence += 1;
            self.calls_seen = self.calls_seen.saturating_add(1);
            if !eligible {
                self.ineligible.insert(item_id);
            }
        }
        Ok(())
    }

    fn append_delta(
        &mut self,
        session: &mut Session,
        item_id: &str,
        delta: String,
    ) -> Result<(), String> {
        let Some(tool_item_id) = self.item_ids.get(item_id).copied() else {
            return Err(format!(
                "provider protocol error: orphan tool arguments delta '{item_id}'"
            ));
        };
        if self.completed.contains(item_id) {
            return Ok(());
        }
        let arguments = self.arguments.entry(item_id.to_string()).or_default();
        if arguments.len().saturating_add(delta.len()) > self.limits.arguments_bytes {
            self.completed.insert(item_id.to_string());
            self.arguments.insert(item_id.to_string(), "{}".to_string());
            let _ =
                session.set_provider_tool_item_input_by_provider_item_id(item_id, "{}".to_string());
            if session
                .provider_tool_item(tool_item_id)
                .is_some_and(|tool| tool.name() == "shell")
            {
                let _ = session.settle_provider_shell_call(
                    tool_item_id,
                    ShellResult::error(
                        ShellErrorCode::InvalidArguments,
                        "provider tool arguments exceed configured limit",
                    ),
                );
            } else {
                let _ = session.finish_provider_tool_item(
                    tool_item_id,
                    ToolItemStatus::Failed,
                    "Error [invalid_arguments]: provider tool arguments exceed configured limit.",
                );
            }
            self.mark_terminal_for_item(item_id);
            return Ok(());
        }
        arguments.push_str(&delta);
        Ok(())
    }

    fn complete(
        &mut self,
        session: &mut Session,
        item_id: &str,
        arguments: String,
    ) -> Result<(), String> {
        let Some(tool_item_id) = self.item_ids.get(item_id).copied() else {
            return Err(format!(
                "provider protocol error: orphan tool arguments completion '{item_id}'"
            ));
        };
        let Some(tool) = session.provider_tool_item(tool_item_id) else {
            return Err(format!(
                "provider protocol error: missing tool item '{item_id}'"
            ));
        };
        let tool_name = tool.name().to_string();
        if !self.completed.insert(item_id.to_string()) {
            let comparable_arguments = if tool_name == "shell" {
                parse_shell_input(&arguments)
                    .ok()
                    .and_then(|input| serde_json::to_string(&input).ok())
            } else {
                Some(arguments.clone())
            };
            if self
                .arguments
                .get(item_id)
                .zip(comparable_arguments.as_ref())
                .is_some_and(|(first, second)| first == second)
            {
                return Ok(());
            }
            if tool_name == "shell" {
                let sequence = *self
                    .sequences
                    .get(item_id)
                    .expect("started calls have a sequence");
                let _ = session.settle_provider_shell_call(
                    tool_item_id,
                    ShellResult::error(
                        ShellErrorCode::InvalidArguments,
                        "conflicting provider tool arguments completion",
                    ),
                );
                self.ready.remove(&sequence);
                self.shell_inputs.remove(&sequence);
                self.mark_terminal(sequence);
            }
            return Err(format!(
                "provider protocol error: conflicting tool arguments completion '{item_id}'"
            ));
        }

        if arguments.len() > self.limits.arguments_bytes {
            self.arguments.insert(item_id.to_string(), "{}".to_string());
            let _ =
                session.set_provider_tool_item_input_by_provider_item_id(item_id, "{}".to_string());
            if tool_name == "shell" {
                let _ = session.settle_provider_shell_call(
                    tool_item_id,
                    ShellResult::error(
                        ShellErrorCode::InvalidArguments,
                        "provider tool arguments exceed configured limit",
                    ),
                );
            } else {
                let _ = session.finish_provider_tool_item(
                    tool_item_id,
                    ToolItemStatus::Failed,
                    "Error [invalid_arguments]: provider tool arguments exceed configured limit.",
                );
            }
            self.mark_terminal_for_item(item_id);
            return Ok(());
        }
        if tool_name == "shell" {
            let sequence = *self
                .sequences
                .get(item_id)
                .expect("started calls have a sequence");
            match parse_shell_input(&arguments) {
                Ok(input) => {
                    let arguments = serde_json::to_string(&input).map_err(|error| {
                        format!("provider protocol error: invalid shell arguments: {error}")
                    })?;
                    self.arguments
                        .insert(item_id.to_string(), arguments.clone());
                    session
                        .set_provider_tool_item_input_by_provider_item_id(item_id, arguments)
                        .map_err(|_| {
                            format!(
                                "provider protocol error: invalid tool arguments completion '{item_id}'"
                            )
                        })?;
                    if self.ineligible.contains(item_id) {
                        let _ = session.settle_provider_shell_call(
                            tool_item_id,
                            ShellResult::error(
                                ShellErrorCode::UnknownTool,
                                "shell is not eligible for this call",
                            ),
                        );
                        self.mark_terminal(sequence);
                        return Ok(());
                    }
                    session
                        .await_provider_shell_approval(tool_item_id)
                        .map_err(|_| "provider protocol error: invalid shell approval state")?;
                    self.ready.insert(
                        sequence,
                        ToolInvocation::shell(
                            sequence,
                            tool_item_id,
                            input.clone(),
                            self.workspace_root.clone(),
                            self.shell.clone(),
                        ),
                    );
                    self.shell_inputs.insert(sequence, (tool_item_id, input));
                }
                Err(result) => {
                    session
                        .settle_provider_shell_call(tool_item_id, result)
                        .map_err(|_| "provider protocol error: invalid shell result state")?;
                    self.mark_terminal(sequence);
                }
            }
            return Ok(());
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
        if self.ineligible.contains(item_id) {
            let _ = session.finish_provider_tool_item(
                tool_item_id,
                ToolItemStatus::Failed,
                "Error [unknown_tool]: invalid tool arguments.",
            );
            self.mark_terminal_for_item(item_id);
            return Ok(());
        }
        let result = serde_json::from_str(&arguments)
            .map_err(|_| ToolFailure::InvalidArguments)
            .and_then(|value| self.catalog.validate(&tool_name, &value))
            .and_then(|arguments| self.resolve(&arguments));
        match result {
            Ok((arguments, path)) => {
                let sequence = *self
                    .sequences
                    .get(item_id)
                    .expect("started calls have a sequence");
                self.ready.insert(
                    sequence,
                    ToolInvocation::new(
                        sequence,
                        tool_item_id,
                        arguments,
                        path,
                        self.limits.edit_source_bytes,
                        self.limits.edit_result_bytes,
                    ),
                );
                self.mark_terminal(sequence);
                Ok(())
            }
            Err(failure) => {
                let _ = session.finish_provider_tool_item(
                    tool_item_id,
                    ToolItemStatus::Failed,
                    format!("Error [{}]: invalid tool arguments.", failure.code()),
                );
                self.mark_terminal_for_item(item_id);
                Ok(())
            }
        }
    }

    fn take_admissible(&mut self) -> Vec<ToolInvocation> {
        let mut invocations = Vec::new();
        while self.terminal.remove(&self.next_admission) {
            if let Some(invocation) = self.ready.remove(&self.next_admission) {
                invocations.push(invocation);
            }
            self.next_admission += 1;
        }
        invocations
    }

    fn execute_approved(&mut self, session: &Session) -> Result<(), String> {
        let mut sequences = self.shell_inputs.keys().copied().collect::<Vec<_>>();
        if sequences.is_empty() {
            return Err("no shell calls await execution".to_string());
        }
        sequences.sort_unstable();
        for sequence in &sequences {
            let item_id = self
                .ready
                .get(sequence)
                .map(ToolInvocation::item_id)
                .ok_or_else(|| "shell approval batch has already executed".to_string())?;
            match session.tool_item_status(item_id) {
                Some(ToolItemStatus::Approved | ToolItemStatus::Denied) => {}
                Some(ToolItemStatus::AwaitingApproval) => {
                    return Err(
                        "every shell call must be approved or denied before execution".to_string(),
                    );
                }
                _ => return Err("shell approval batch is no longer executable".to_string()),
            }
        }
        for sequence in sequences {
            if self.ready.get(&sequence).is_some_and(|invocation| {
                session.tool_item_status(invocation.item_id()) == Some(ToolItemStatus::Denied)
            }) {
                self.ready.remove(&sequence);
            }
            self.mark_terminal(sequence);
        }
        Ok(())
    }

    fn approval_batch(&self, session: &Session) -> Option<ApprovalBatch> {
        let mut calls = self
            .shell_inputs
            .iter()
            .filter_map(|(sequence, (tool_item_id, input))| {
                let decision = match session.tool_item_status(*tool_item_id)? {
                    ToolItemStatus::AwaitingApproval => ApprovalDecision::Awaiting,
                    ToolItemStatus::Approved => ApprovalDecision::Approved,
                    ToolItemStatus::Denied => ApprovalDecision::Denied,
                    _ => return None,
                };
                Some((
                    *sequence,
                    ApprovalCall {
                        tool_item_id: *tool_item_id,
                        command: input.command.clone(),
                        timeout_ms: input.timeout_ms,
                        decision,
                    },
                ))
            })
            .collect::<Vec<_>>();
        calls.sort_unstable_by_key(|(sequence, _)| *sequence);
        (!calls.is_empty()).then(|| ApprovalBatch {
            calls: calls.into_iter().map(|(_, call)| call).collect(),
            workspace_root: authority_path_display(&self.workspace_root),
            shell: authority_path_display(&self.shell),
        })
    }

    fn take_terminal_update(&mut self) -> bool {
        std::mem::take(&mut self.terminal_update)
    }

    fn mark_terminal_for_item(&mut self, item_id: &str) {
        let sequence = *self
            .sequences
            .get(item_id)
            .expect("started calls have a sequence");
        self.mark_terminal(sequence);
    }

    fn mark_terminal(&mut self, sequence: usize) {
        self.terminal.insert(sequence);
        self.terminal_update = true;
    }

    fn fail_incomplete(&mut self, session: &mut Session) {
        for (provider_item_id, tool_item_id) in self.item_ids.clone() {
            if self.completed.insert(provider_item_id.clone()) {
                if session
                    .provider_tool_item(tool_item_id)
                    .is_some_and(|tool| tool.name() == "shell")
                {
                    let _ = session.settle_provider_shell_call(
                        tool_item_id,
                        ShellResult::error(
                            ShellErrorCode::InvalidArguments,
                            "incomplete provider tool call",
                        ),
                    );
                } else {
                    let _ = session.finish_provider_tool_item(
                        tool_item_id,
                        ToolItemStatus::Failed,
                        "Error [invalid_arguments]: incomplete provider tool call.",
                    );
                }
                self.mark_terminal_for_item(&provider_item_id);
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

fn accept_submitting_turn_on_first_provider_event(session: &mut Session) -> Result<(), AgentError> {
    if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
        session
            .mark_submitting_user_turns_done(&session.submitting_user_turn_ids())
            .map_err(map_user_turn_update_error)?;
        session.start_assistant_turn();
    }
    Ok(())
}

fn can_start_provider_call(session: &Session) -> bool {
    ((session.has_ready_user_turn() || session.has_submitting_user_turn())
        && !session.has_active_assistant_turn())
        || session.has_assistant_continuation_ready()
}

fn has_user_turn_provider_start(session: &Session) -> bool {
    session.has_ready_user_turn() || session.has_submitting_user_turn()
}

fn recover_startup_gap_user_turn(session: &mut Session) -> Result<(), AgentError> {
    if session.has_submitting_user_turn() {
        revert_submitting_user_turns(session)?;
    }
    Ok(())
}

async fn shutdown_active_work(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
) -> Result<(), AgentError> {
    cancel_and_drain_scheduler(
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        allow_startup_call,
    )
    .await?;
    if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
        recover_startup_gap_user_turn(session)?;
    } else {
        session.interrupt_assistant_turn();
    }
    shutdown_without_stream(session, session_runtime, event_tx).await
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

fn restoration_event(
    session: &Session,
    failures: Vec<crate::agent::protocol::FileReferenceFailure>,
) -> AgentEvent {
    AgentEvent::UserTurnsRestored {
        session_id: session.id(),
        turns: session.pending_restorations().to_vec(),
        failures,
    }
}

async fn send_restored_user_turns(event_tx: &mpsc::Sender<AgentEvent>, session: &Session) -> bool {
    session.pending_restorations().is_empty()
        || event_tx
            .send(restoration_event(session, Vec::new()))
            .await
            .is_ok()
}

async fn acknowledge_restorations(
    session: &mut Session,
    runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    session_id: uuid::Uuid,
    turn_ids: &[crate::agent::types::TurnId],
) {
    if let Err(err) = runtime.acknowledge_restorations(session, session_id, turn_ids) {
        // Keep the durable copy for redelivery if acknowledgment cannot be committed.
        let _ = send_error(
            event_tx,
            AgentError::Other(format!("restoration acknowledgment failed: {err}")),
        )
        .await;
    }
}

async fn send_approval_batch(
    event_tx: &mpsc::Sender<AgentEvent>,
    batch: Option<ApprovalBatch>,
) -> bool {
    event_tx
        .send(AgentEvent::ApprovalBatch(batch))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::session_runtime::StartupSessionMode;
    use crate::project::Project;
    use crate::session_store::SessionStore;

    #[test]
    fn checkpointed_append_cannot_recover_as_ready_before_reading_new_reference() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(turn_id).unwrap();
        append_pending_user_turn(&mut session, UserMessage::new("also @missing.txt")).unwrap();
        runtime.persist(&session).unwrap();

        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert!(
            !recovered.has_ready_user_turn(),
            "unread references must not be provider eligible"
        );
    }

    #[tokio::test]
    async fn activated_pending_references_keep_accumulating_while_reads_are_running() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("first.txt"), "first").unwrap();
        std::fs::write(workspace.path().join("second.txt"), "second").unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("@first.txt"));
        runtime.persist(&session).unwrap();
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(session.open_accumulation_turn_id(), None);
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        prepare_activated_session(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            workspace.path(),
            &ToolLimits::default(),
            &mut allow,
        )
        .await
        .unwrap();
        // Start the recovered read, but enqueue more input before consuming completion.
        let event = scheduler.next_event().await;
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &mut allow,
            event,
            true,
        )
        .await
        .unwrap();
        enqueue_user_message(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            workspace.path(),
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("also @second.txt"),
        )
        .await
        .unwrap();
        while !scheduler.is_idle() {
            let event = scheduler.next_event().await;
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        assert_eq!(session.turns().len(), 1);
        let Turn::User(user) = &session.turns()[0] else {
            unreachable!()
        };
        assert_eq!(user.id, turn_id);
        assert_eq!(user.status(), UserTurnStatus::Ready);
        assert_eq!(user.items.len(), 2);
        assert_eq!(user.tool_items().len(), 2);
        assert!(session.validate().is_ok());
    }

    #[tokio::test]
    async fn file_hashes_round_trip_and_deduplicate_actual_reads_across_turns() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        for (text, expected_outputs) in [("first", 1), ("first", 1), ("second", 2), ("first", 3)] {
            std::fs::write(workspace.path().join("context.txt"), text).unwrap();
            enqueue_user_message(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                workspace.path(),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("read @context.txt @./context.txt"),
            )
            .await
            .unwrap();
            while !scheduler.is_idle() {
                let event = scheduler.next_event().await;
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut coordinator,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            let batch = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&batch).unwrap();
            let Turn::User(user) = session.turns().last().unwrap() else {
                panic!("missing user turn")
            };
            assert_eq!(user.tool_items().len(), 1);
            use sha2::Digest;
            assert_eq!(
                user.tool_items()[0].source_sha256,
                Some(format!("{:x}", sha2::Sha256::digest(text.as_bytes())))
            );
            let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
            assert_eq!(
                prompt
                    .iter()
                    .filter(|turn| matches!(
                        turn,
                        crate::agent::projection::PromptTurn::ToolOutput { .. }
                    ))
                    .count(),
                expected_outputs
            );
            runtime.persist(&session).unwrap();
        }
        std::fs::write(
            workspace.path().join("context.txt"),
            "changed after all submissions",
        )
        .unwrap();
        let (_, replay) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(
            crate::agent::projection::prompt_turns_for_pending_call(&session),
            crate::agent::projection::prompt_turns_for_pending_call(&replay)
        );
    }

    #[tokio::test]
    async fn rejected_text_survives_receiver_closure_after_acceptance() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        let limits = ToolLimits::default();
        let submission = enqueue_user_message(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            workspace.path(),
            &limits,
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("keep @../invalid.txt"),
        );
        let (result, ()) = tokio::join!(submission, async move {
            assert!(matches!(
                rx.recv().await,
                Some(AgentEvent::SubmissionAccepted { .. })
            ));
            drop(rx);
        });
        assert!(!result.unwrap());
        assert!(session.turns().is_empty());
        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(
            recovered.pending_restorations()[0].items,
            ["keep @../invalid.txt"]
        );
    }

    #[tokio::test]
    async fn accepted_stream_failure_preserves_next_turn_reads_for_submission() {
        for event in [
            None,
            Some(ProviderEvent::Error(
                crate::provider::types::ProviderError::Network {
                    message: "connection lost".into(),
                    retryable: true,
                },
            )),
        ] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join("next.txt"), "next context").unwrap();
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().to_path_buf(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let first = session.create_pending_user_turn(UserMessage::new("first"));
            session.mark_user_turn_ready(first).unwrap();
            let selected = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&selected).unwrap();
            session.start_assistant_turn();
            session.append_response_text("partial response");
            let shell_id = session
                .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
                .unwrap();
            session.await_provider_shell_approval(shell_id).unwrap();
            let (tx, _rx) = mpsc::channel(64);
            let mut scheduler = Scheduler::new();
            let mut materialization = None;
            let mut allow = false;
            enqueue_user_message(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                workspace.path(),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("next @next.txt"),
            )
            .await
            .unwrap();
            // The queued Started event has not been acknowledged: failure deterministically
            // occurs before any file read executes, without timing sleeps.
            let mut calls = ToolCallAssembly::new(
                workspace.path().to_path_buf(),
                PathBuf::from("/bin/sh"),
                vec!["read".into()],
                ToolLimits::default(),
                0,
            )
            .unwrap();
            let mut interrupt_after = false;
            handle_stream_event(
                &mut session,
                &mut runtime,
                event,
                &tx,
                &mut allow,
                &mut calls,
                &mut scheduler,
                &mut materialization,
                &mut interrupt_after,
            )
            .await
            .unwrap();
            assert_eq!(
                session.tool_item_status(shell_id),
                Some(ToolItemStatus::Interrupted)
            );
            assert!(matches!(
                serde_json::from_str::<ShellResult>(session.tool_item_output(shell_id).unwrap())
                    .unwrap(),
                ShellResult::Interrupted { .. }
            ));
            assert!(
                materialization.is_some(),
                "provider failure must not detach user preparation"
            );
            while !scheduler.is_idle() {
                let event = scheduler.next_event().await;
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            assert!(allow && can_start_provider_call(&session));
            assert!(
                matches!(&session.turns()[1], Turn::Assistant(turn) if turn.status() == crate::agent::types::TurnStatus::Interrupted)
            );
            let batch = session.select_ready_user_turns();
            assert_eq!(batch.len(), 1);
            let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
            assert!(prompt.iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::ToolOutput {output, ..} if output.contains("next context"))));
            assert_eq!(
                store
                    .read(session.id())
                    .unwrap()
                    .session
                    .turns()
                    .last()
                    .and_then(|turn| match turn {
                        Turn::User(user) => Some(user.status()),
                        _ => None,
                    }),
                Some(UserTurnStatus::Ready)
            );
        }
    }

    #[tokio::test]
    async fn drained_materialization_ignores_late_success_and_preserves_durable_text() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (event_tx, _event_rx) = mpsc::channel(64);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow_startup = false;
        enqueue_user_message(
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            workspace.path(),
            &ToolLimits::default(),
            &mut allow_startup,
            uuid::Uuid::new_v4(),
            UserMessage::new("read @context.txt"),
        )
        .await
        .unwrap();
        let Some(SchedulerEvent::Started { item_id, .. }) = scheduler.next_event().await else {
            panic!("expected read start")
        };
        assert!(scheduler.acknowledge_started(item_id));
        let late_success = scheduler.next_event().await;
        assert!(matches!(
            &late_success,
            Some(SchedulerEvent::Finished { result: Ok(_), .. })
        ));
        cancel_and_drain_scheduler(
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup,
        )
        .await
        .unwrap();
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup,
            late_success,
            true,
        )
        .await
        .unwrap();
        let Turn::User(user) = &session.turns()[0] else {
            panic!("expected user")
        };
        assert_eq!(user.status(), UserTurnStatus::Materializing);
        assert!(user.tool_items().is_empty());
        assert_eq!(
            store.read(session.id()).unwrap().session.turns(),
            session.turns()
        );
    }
    fn shell_assembly(allowed_tool_names: Vec<String>, limits: ToolLimits) -> ToolCallAssembly {
        ToolCallAssembly::new(
            PathBuf::from("."),
            PathBuf::from("/bin/sh"),
            allowed_tool_names,
            limits,
            0,
        )
        .unwrap()
    }

    fn shell_error(session: &Session, item_id: ItemId) -> serde_json::Value {
        serde_json::from_str(session.tool_item_output(item_id).unwrap()).unwrap()
    }

    #[test]
    fn correlated_shell_protocol_failures_persist_structured_errors() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let mut assembly = shell_assembly(vec!["shell".to_string()], ToolLimits::default());

        assembly
            .start(
                &mut session,
                "invalid".to_string(),
                "call_invalid".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let invalid_id = *assembly.item_ids.get("invalid").unwrap();
        assembly
            .complete(&mut session, "invalid", "{}".to_string())
            .unwrap();

        assembly
            .start(
                &mut session,
                "incomplete".to_string(),
                "call_incomplete".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let incomplete_id = *assembly.item_ids.get("incomplete").unwrap();
        assembly.fail_incomplete(&mut session);

        assembly
            .start(
                &mut session,
                "duplicate".to_string(),
                "call_duplicate".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let duplicate_id = *assembly.item_ids.get("duplicate").unwrap();
        assert!(
            assembly
                .start(
                    &mut session,
                    "duplicate".to_string(),
                    "call_duplicate".to_string(),
                    "shell".to_string(),
                )
                .is_err()
        );

        for item_id in [invalid_id, incomplete_id, duplicate_id] {
            assert_eq!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Failed)
            );
            assert_eq!(shell_error(&session, item_id)["status"], "error");
        }
    }

    #[test]
    fn oversized_and_ineligible_shell_calls_persist_structured_errors() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let mut oversized = shell_assembly(
            vec!["shell".to_string()],
            ToolLimits {
                arguments_bytes: 1,
                ..ToolLimits::default()
            },
        );
        oversized
            .start(
                &mut session,
                "oversized".to_string(),
                "call_oversized".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let oversized_id = *oversized.item_ids.get("oversized").unwrap();
        oversized
            .append_delta(&mut session, "oversized", "xx".to_string())
            .unwrap();

        let mut ineligible = shell_assembly(Vec::new(), ToolLimits::default());
        ineligible
            .start(
                &mut session,
                "ineligible".to_string(),
                "call_ineligible".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let ineligible_id = *ineligible.item_ids.get("ineligible").unwrap();
        ineligible
            .complete(
                &mut session,
                "ineligible",
                r#"{"command":"pwd"}"#.to_string(),
            )
            .unwrap();

        for item_id in [oversized_id, ineligible_id] {
            assert_eq!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Failed)
            );
            assert_eq!(shell_error(&session, item_id)["status"], "error");
        }
    }
    #[tokio::test]
    async fn shell_settlement_does_not_interrupt_for_materializing_user_input() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session.await_provider_shell_approval(tool_id).unwrap();
        session.approve_provider_shell_call(tool_id).unwrap();
        session.start_provider_tool_item(tool_id).unwrap();
        session.await_tool_response();
        let user_id = session.create_pending_user_turn(UserMessage::new("@context.txt"));
        session.start_user_turn_materialization(user_id).unwrap();
        let (tx, _rx) = mpsc::channel(16);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow = false;
        let result = ShellResult::completed("workspace", "", Some(0), None, false, false, false);
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &mut allow,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                item_id: tool_id,
                result: Ok(serde_json::to_string(&result).unwrap().into()),
                outcome: CompletionOutcome::Shell(result),
                work: crate::tool::SchedulerWork::ProviderTool,
            }),
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Completed)
        );
        assert!(session.has_active_assistant_turn());
        assert!(!session.has_ready_user_turn());
        assert!(
            matches!(&session.turns()[1], Turn::User(user) if user.status() == UserTurnStatus::Materializing)
        );
    }
    #[tokio::test]
    async fn cancellation_and_session_changes_preserve_reads_and_revoke_shell_approval() {
        for action in ["cancel", "new", "switch"] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().to_path_buf(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut target_runtime, target) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            target_runtime.persist(&target).unwrap();
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let session_id = session.id();
            let first = session.create_pending_user_turn(UserMessage::new("first"));
            session.mark_user_turn_ready(first).unwrap();
            let selected = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&selected).unwrap();
            session.start_assistant_turn();
            let shell_id = session
                .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
                .unwrap();
            session.await_provider_shell_approval(shell_id).unwrap();
            session.approve_provider_shell_call(shell_id).unwrap();
            session.await_tool_response();
            let (tx, _rx) = mpsc::channel(128);
            let mut scheduler = Scheduler::new();
            let mut materialization = None;
            let mut allow = false;
            enqueue_user_message(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                workspace.path(),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("@context.txt"),
            )
            .await
            .unwrap();
            assert!(materialization.is_some());
            let command = match action {
                "cancel" => Command::Cancel,
                "new" => Command::NewSession,
                _ => Command::SwitchSession(target.id()),
            };
            process_idle_command(
                &mut session,
                &mut runtime,
                command,
                &tx,
                &mut CallSettings::default(),
                &PromptModeRegistry::built_in(),
                &mut "code".to_string(),
                &mut allow,
                &mut scheduler,
                &mut materialization,
                workspace.path(),
                &ToolLimits::default(),
                &mut None,
            )
            .await
            .unwrap();
            assert!(scheduler.is_idle());
            let saved = store.read(session_id).unwrap().session;
            assert_eq!(
                saved.tool_item_status(shell_id),
                Some(ToolItemStatus::Interrupted)
            );
            let (_, recovered) =
                SessionRuntime::start(store, StartupSessionMode::Resume(session_id)).unwrap();
            assert_eq!(recovered.pending_restorations()[0].items, ["@context.txt"]);
            assert!(!recovered.has_ready_user_turn());
        }
    }
}
