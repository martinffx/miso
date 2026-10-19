//! Settles scheduler events into the session: the reducer the root loop, its
//! cancellation drains, and the loop tests all drive.

use super::WorkState;
use super::{
    has_user_turn_provider_start, is_root, map_tool_item_update_error, map_user_turn_update_error,
    restoration_event, send_snapshot, settle_turn,
};
use crate::agent::live_session::LiveSession;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::protocol::{AgentError, AgentEvent};
use crate::agent::types::{Session, ToolItemStatus};
use crate::tool::SchedulerEvent;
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
            if is_root(session) {
                session.live_mut().set_preparation_failures(failures);
                Ok(None)
            } else {
                Ok(Some(restoration_event(session, failures)))
            }
        }
        MaterializationOutcome::Cancelled => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_scheduler_event(
    live: &mut LiveSession,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
    event: Option<SchedulerEvent>,
    emit_snapshot: bool,
) -> Result<bool, AgentError> {
    if event
        .as_ref()
        .is_some_and(SchedulerEvent::is_user_materialization)
    {
        return match event {
            Some(SchedulerEvent::Started { item_id, .. }) => {
                if !work.scheduler.acknowledge_started(item_id) {
                    return Err(AgentError::Other(
                        "scheduler could not acknowledge a started user context load".to_string(),
                    ));
                }
                Ok(true)
            }
            Some(SchedulerEvent::Finished {
                item_id, result, ..
            }) => {
                let Some(coordinator) = work.materialization.as_mut() else {
                    return Ok(true);
                };
                let turn_id = coordinator.turn_id();
                let Some(outcome) = coordinator.settle(item_id, result) else {
                    return Ok(true);
                };
                let rejection = live.update(|session| {
                    apply_materialization_outcome(
                        session,
                        &mut work.materialization,
                        turn_id,
                        outcome,
                    )
                })?;
                work.allow_startup_call = has_user_turn_provider_start(live.session());
                if !send_snapshot(live, event_tx).await {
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
            live.update(|session| session.prepare_provider_tool(item_id, request))
                .map_err(map_tool_item_update_error)?;
            if emit_snapshot {
                return Ok(send_snapshot(live, event_tx).await);
            }
            Ok(true)
        }
        Some(SchedulerEvent::Started { item_id, .. }) => {
            if !matches!(
                live.session().tool_item_status(item_id),
                Some(ToolItemStatus::Pending | ToolItemStatus::Approved)
            ) {
                // The Session no longer wants this call run (it was cancelled or interrupted
                // while it waited to start): refuse the start instead of running the tool.
                work.scheduler.reject_started(item_id);
                return Ok(true);
            }
            live.update(|session| session.start_provider_tool_item(item_id))
                .map_err(map_tool_item_update_error)?;
            if emit_snapshot && !send_snapshot(live, event_tx).await {
                return Ok(false);
            }
            if !work.scheduler.acknowledge_started(item_id) {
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
            if live
                .session()
                .tool_item_status(item_id)
                .is_some_and(|status| status.is_open())
            {
                let is_todo = live
                    .session()
                    .provider_tool_item(item_id)
                    .is_some_and(|tool| tool.name() == "todo");
                let allow_continuation = if is_todo {
                    // A checklist and its terminal result must become live together: prepare
                    // both on a candidate and apply it with one update.
                    let mut candidate = live.session().clone();
                    if result.status() == crate::tool::ToolStatus::Completed {
                        let replaced = crate::agent::todo::TodoUpdate::from_result(&result)
                            .and_then(|update| {
                                candidate
                                    .replace_todos(update.todos)
                                    .map_err(|error| error.to_string())
                            });
                        if let Err(message) = replaced {
                            result = crate::tool::ToolResult::from_execution(
                                Err(crate::tool::ToolError::failure("protocol_error", message)),
                                true,
                            );
                        }
                    }
                    candidate
                        .settle_provider_tool(item_id, result)
                        .map_err(map_tool_item_update_error)?;
                    let allow = settle_turn(&mut candidate).allows_startup_call();
                    live.update(|session| *session = candidate);
                    allow
                } else {
                    live.update(|session| session.settle_provider_tool(item_id, result))
                        .map_err(map_tool_item_update_error)?;
                    live.update(settle_turn).allows_startup_call()
                };
                live.update(|session| session.live_mut().prune_tool_progress(item_id));
                work.allow_startup_call |= allow_continuation;
                return Ok(!emit_snapshot || send_snapshot(live, event_tx).await);
            }
            Ok(true)
        }
        Some(SchedulerEvent::Progress { item_id, progress }) => {
            if is_root(live.session()) {
                // The root publishes progress in its live state; only a running tool has any.
                if live.session().tool_item_status(item_id) == Some(ToolItemStatus::Running) {
                    live.update(|session| session.live_mut().set_tool_progress(item_id, progress));
                }
                return Ok(true);
            }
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
    live: &mut LiveSession,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
) -> Result<(), AgentError> {
    work.scheduler.cancel_provider_tools();
    while work.scheduler.has_provider_work() {
        let event = work.scheduler.next_event().await;
        handle_scheduler_event(live, event_tx, work, event, false).await?;
    }
    live.update(|session| session.interrupt_open_tool_items());
    live.update(|session| session.cancel_running_tool_items());
    live.update(|session| session.live_mut().clear_tool_progress());
    Ok(())
}

pub(super) async fn cancel_and_drain_scheduler(
    live: &mut LiveSession,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
) -> Result<(), AgentError> {
    // Detach before draining: a completed read may still have an undelivered result.
    // Switch and shutdown retain durable Materializing text for activation recovery.
    work.materialization = None;
    let had_scheduler_work = !work.scheduler.is_idle();
    work.scheduler.cancel();
    let mut first_error = None;
    while !work.scheduler.is_idle() {
        let event = work.scheduler.next_event().await;
        match handle_scheduler_event(live, event_tx, work, event, false).await {
            Ok(_) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }

    let interrupted_shell_items = live.update(|session| session.interrupt_open_tool_items());
    let cancelled_open_items = live.update(|session| session.cancel_running_tool_items());
    live.update(|session| session.live_mut().clear_tool_progress());
    if had_scheduler_work || cancelled_open_items || interrupted_shell_items {
        let _ = event_tx.try_send(AgentEvent::SessionSnapshot(live.session().clone()));
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}
