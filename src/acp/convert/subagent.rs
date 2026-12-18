//! A Subagent as a child thread: who it is, and what it is doing.

use agent_client_protocol::v1::schema::{
    Error, ErrorStopReason, IdleStateUpdate, IdleStopReason, RunningStateUpdate, SessionUpdate,
    StateUpdate, SubagentUpdate,
};
use uuid::Uuid;

use super::text::escaped;
use super::{TITLE_CHARS, one_line};
use crate::agent::types::{DelegationMetadata, RunOutcome};

/// What a Subagent is doing, as the editor is told.
pub(in crate::acp) enum Work<'a> {
    Running,
    /// Not running, and how it ended when that is known.
    Idle(Option<&'a RunOutcome>),
}

/// The update for Subagent `id` on the root's thread. `named` gives its title and description, which the
/// first update about it carries; `work` says what it does, when that changed. It advertises no
/// capabilities, so the editor cannot change or cancel it.
pub(in crate::acp) fn subagent_update(
    id: Uuid,
    named: Option<&DelegationMetadata>,
    work: Option<Work<'_>>,
) -> SessionUpdate {
    let line = |text: &str| one_line(&escaped(text), TITLE_CHARS);
    let mut update = SubagentUpdate::new(id.to_string());
    if let Some(delegation) = named {
        update = update
            .title(line(&delegation.label))
            .description(line(&delegation.definition));
    }
    if let Some(work) = work {
        update = update.state(match work {
            Work::Running => StateUpdate::Running(RunningStateUpdate::new()),
            Work::Idle(outcome) => {
                StateUpdate::Idle(IdleStateUpdate::new().stop_reason(outcome.map(stop_reason)))
            }
        });
    }
    SessionUpdate::SubagentUpdate(update)
}

/// Interrupted is as the TUI shows it: the work was stopped, not that it failed.
fn stop_reason(outcome: &RunOutcome) -> IdleStopReason {
    match outcome {
        RunOutcome::Completed { .. } => IdleStopReason::EndTurn,
        RunOutcome::Cancelled { .. } | RunOutcome::Interrupted { .. } => IdleStopReason::Cancelled,
        RunOutcome::Failed { error, .. } => {
            let failure = Error::internal_error().data(serde_json::Value::from(error.as_str()));
            IdleStopReason::Error(ErrorStopReason::new().error(failure))
        }
    }
}
