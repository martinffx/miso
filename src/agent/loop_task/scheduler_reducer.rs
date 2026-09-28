//! Settles scheduler events into the session: the reducer the root loop, its
//! cancellation drains, and the loop tests all drive.

use super::{
    has_user_turn_provider_start, map_tool_item_update_error, map_user_turn_update_error,
    persist_completed_outcome, persist_required, restoration_event, send_snapshot,
};
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::protocol::{AgentError, AgentEvent};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::types::{Session, ToolItemStatus};
use crate::tool::{Scheduler, SchedulerEvent};
use tokio::sync::mpsc;

pub(super) fn apply_materialization_outcome(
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
pub(super) async fn handle_scheduler_event(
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
                        "scheduler could not acknowledge a started user context load".to_string(),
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
                persist_completed_outcome(session_runtime, session, event_tx).await?;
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
            None | Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. }) => {
                Ok(true)
            }
        };
    }
    match event {
        Some(SchedulerEvent::Prepared {
            item_id, request, ..
        }) => {
            session
                .prepare_provider_tool(item_id, request)
                .map_err(map_tool_item_update_error)?;
            persist_required(session_runtime, session, event_tx).await?;
            if emit_snapshot {
                return Ok(send_snapshot(event_tx, session).await);
            }
            Ok(true)
        }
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
        Some(SchedulerEvent::Finished {
            item_id,
            mut result,
            ..
        }) => {
            if session
                .tool_item_status(item_id)
                .is_some_and(|status| status.is_open())
            {
                let is_todo = session
                    .provider_tool_item(item_id)
                    .is_some_and(|tool| tool.name() == "todo");
                // A checklist and its terminal result must become live together, after saving.
                let mut candidate = is_todo.then(|| session.clone());
                let settling = candidate.as_mut().unwrap_or(session);
                if is_todo && result.status() == crate::tool::ToolStatus::Completed {
                    match crate::agent::todo::TodoUpdate::from_result(&result) {
                        Ok(update) => settling.todos = update.todos,
                        Err(message) => {
                            result = crate::tool::ToolResult::from_execution(
                                Err(crate::tool::ToolError::failure("protocol_error", message)),
                                true,
                            );
                        }
                    }
                }
                settling
                    .settle_provider_tool(item_id, result)
                    .map_err(map_tool_item_update_error)?;
                let allow_continuation =
                    if settling.has_ready_user_turn() && !settling.has_open_tool_item() {
                        settling.interrupt_assistant_turn();
                        true
                    } else {
                        settling.has_assistant_continuation_ready()
                    };
                persist_completed_outcome(session_runtime, settling, event_tx).await?;
                if let Some(candidate) = candidate {
                    *session = candidate;
                }
                *allow_startup_call |= allow_continuation;
                return Ok(!emit_snapshot || send_snapshot(event_tx, session).await);
            }
            Ok(true)
        }
        Some(SchedulerEvent::Progress { item_id, progress }) => {
            match event_tx.try_send(AgentEvent::ToolProgress {
                tool_item_id: item_id,
                progress,
            }) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(true),
                Err(mpsc::error::TrySendError::Closed(_)) => Ok(false),
            }
        }
        None => Ok(true),
    }
}

// A failed provider stream must not cancel the next User Turn's file reads.
pub(super) async fn cancel_and_drain_provider_tools(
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
    session.interrupt_open_tool_items();
    session.cancel_running_tool_items();
    persist_required(runtime, session, event_tx).await
}

pub(super) async fn cancel_and_drain_scheduler(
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

    let interrupted_shell_items = session.interrupt_open_tool_items();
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
