//! User Shell Calls in the loop: `Action::SubmitShell` records a User Turn holding a running
//! `shell` Tool Item and runs it through the scheduler as user-requested work (ADR-0001), in any
//! Mode, with no approval and outside the Sandbox. The result settles the Tool Item and records
//! the turn.

use super::send_error;
use crate::command::submission::check_input;
use miso_core::protocol::{AgentError, Outcome};
use miso_core::tool::ToolStatus;
use miso_core::types::{ItemId, TurnId};
use miso_session::LiveSession;
use miso_tools::{Scheduler, SchedulerEvent, ToolInvocation, ToolRegistry};
use std::collections::HashMap;

/// The User Shell Calls still running: each Tool Item and the User Turn that holds it.
#[derive(Default)]
pub(super) struct UserShells {
    running: HashMap<ItemId, TurnId>,
}

impl UserShells {
    /// Whether `event` belongs to a running User Shell Call rather than a model call or a
    /// materialization load.
    pub(super) fn owns(&self, event: &SchedulerEvent) -> bool {
        match event {
            SchedulerEvent::Prepared { item_id, .. }
            | SchedulerEvent::Started { item_id, .. }
            | SchedulerEvent::Finished { item_id, .. } => self.running.contains_key(item_id),
            SchedulerEvent::Progress { .. } => false,
        }
    }

    /// Whether `item_id` is a running User Shell Call.
    pub(super) fn runs(&self, item_id: ItemId) -> bool {
        self.running.contains_key(&item_id)
    }

    /// Whether a User Shell Call is still running.
    pub(super) fn is_running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Records the User Turn for `command`, acknowledges the submission, and admits the `shell`
    /// tool as user work. A shell tool that is not registered fails the request instead.
    pub(super) fn start(
        &mut self,
        registry: &ToolRegistry,
        live: &mut LiveSession,
        scheduler: &mut Scheduler,
        command: &str,
    ) {
        if let Err(error) = check_input(command) {
            return live.record_rejection(error);
        }
        let arguments = serde_json::json!({ "command": command });
        let tool = match registry.lookup_for_user("shell", &arguments) {
            Ok(tool) => tool,
            Err(error) => {
                let message = format!("shell command could not start: {error}");
                send_error(live, AgentError::Other(message.clone()));
                live.fail_request(message);
                return;
            }
        };
        let mut draft = live.draft();
        let (turn_id, item_id) = draft.apply_certain_decider(|s| s.begin_user_shell_call(command));
        live.commit_or_report(draft);
        live.record_outcome(Outcome::UserTurn);
        // The turn is written and replied before the command runs, like a Composer submission.
        live.finish_request();
        self.running.insert(item_id, turn_id);
        scheduler
            .admit_user_materialization(ToolInvocation::registered(0, item_id, tool, arguments));
    }

    /// Settles one scheduler event of a running User Shell Call into the Session. Returns true
    /// when the call ran to its end (`Completed` or `Failed`), so the model should answer it;
    /// a call the user stopped (`Cancelled` or `Interrupted`) returns false.
    pub(super) fn reduce(
        &mut self,
        live: &mut LiveSession,
        scheduler: &mut Scheduler,
        event: SchedulerEvent,
    ) -> Result<bool, AgentError> {
        match event {
            SchedulerEvent::Started { item_id, .. } => {
                super::work::publish_start_time(live, item_id)?;
                if scheduler.acknowledge_started(item_id) {
                    Ok(false)
                } else {
                    Err(AgentError::Other(
                        "scheduler could not acknowledge a started user shell call".to_string(),
                    ))
                }
            }
            SchedulerEvent::Finished {
                item_id, result, ..
            } => {
                let Some(turn_id) = self.running.remove(&item_id) else {
                    return Ok(false);
                };
                let ran_to_its_end =
                    matches!(result.status(), ToolStatus::Completed | ToolStatus::Failed);
                live.change(|draft| {
                    draft.apply_decider(|s| s.settle_user_shell_call(turn_id, result))?;
                    draft.live_mut().prune_tool_progress(item_id);
                    Ok::<_, AgentError>(())
                })?;
                Ok(ran_to_its_end)
            }
            SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. } => Ok(false),
        }
    }
}
