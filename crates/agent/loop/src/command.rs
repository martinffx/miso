//! `Command`, the in-process envelope an Agent loop is sent, and Composer submissions. The wire
//! carries only its `Action`, which is in `protocol`.

pub(crate) mod submission;

use miso_core::protocol::{Action, Message, ReplySender, RequestId};
use uuid::Uuid;

/// What a new Session needs to build an approved plan: the plan, and the settings of the
/// planning Session as they were at the approval.
#[derive(Debug, Clone)]
pub struct BuildStart {
    pub plan: miso_core::types::ApprovedPlan,
    pub yolo: bool,
    pub auto_approval: bool,
}

/// What an Agent loop is sent: a request, a reload of its live resources, a message for a
/// Subagent, or the in-process shutdown. Only a request gets a `Reply`.
#[allow(private_interfaces)]
#[derive(Debug, Clone)]
pub enum Command {
    /// A Session-changing request that a retry can repeat safely: the Agent commits the action's
    /// effect under `request_id` and sends one `Reply`; a known id gets its first reply again and
    /// the Session is untouched. `session_id` names the target Session: the root's id for a root
    /// action, a child's for an action addressed to that child.
    Request {
        request_id: RequestId,
        session_id: Uuid,
        reply: ReplySender,
        action: Action,
    },
    /// Only the Daemon can offer a destination for an approved review.
    BuildFresh {
        request_id: RequestId,
        session_id: Uuid,
        review_id: Uuid,
        reply: ReplySender,
        destination: tokio::sync::mpsc::Sender<(Box<BuildStart>, ReplySender)>,
        note: Option<miso_core::types::ApprovalNote>,
    },
    /// A verified plan for a staged, empty root to build.
    StartPlan {
        start: Box<BuildStart>,
        reply: ReplySender,
    },
    /// Swap in inputs re-read from disk for future turns and tool calls (`/reload`).
    Reload(Box<crate::reload::RootReload>),
    /// A message another loop delivers to this Subagent; `Message::from` says how its text is
    /// read. It carries no Client reply: the delivering side learns what became of it from the
    /// coordinator, not from this loop.
    Deliver(Message),
    /// Ends the loop when the Server inside `miso -p` stops, once the Session is saved. A root's
    /// open turn, one waiting for the user included, ends Interrupted (`Restart`) and does not
    /// continue. A message the model has not begun to answer stays queued for the next open. No
    /// stop is logged.
    ///
    /// A Subagent's coordinator sends it when the root's loop ends. A Subagent whose turn waits
    /// for the user, or that has not started again yet after a restart, keeps its Assignment
    /// open, and the turn with it; any other settles Cancelled.
    Shutdown,
    /// As `Shutdown`, for a root the user cleared and no Client holds, but a stop of its work is
    /// logged first, so none of it continues, a message queued behind it included. With no work
    /// to stop, none is logged, and a queued message is sent at the next open. Its Subagents are
    /// stopped with it, and each logs the stop.
    Clear,
    /// A terminal follow owns the strong reference until it disconnects.
    PlanReviews(std::sync::Weak<()>),
}

impl Command {
    /// A request for `action` on Session `session_id` under a fresh Request Id, whose reply
    /// nobody waits for.
    pub fn request(session_id: Uuid, action: Action) -> Self {
        let (reply, _) = ReplySender::channel();
        Self::Request {
            request_id: Uuid::new_v4(),
            session_id,
            reply,
            action,
        }
    }
}

#[cfg(test)]
mod tests {
    use miso_core::types::CallSettings;

    #[test]
    fn session_events_commands_and_settings_stay_within_their_size_class() {
        assert!(
            std::mem::size_of::<miso_core::types::event::SessionEvent>() <= 256,
            "SessionEvent grew past its size class"
        );
        assert!(
            std::mem::size_of::<crate::command::Command>() <= 128,
            "Command grew past its size class"
        );
        assert!(
            std::mem::size_of::<CallSettings>() <= 48,
            "CallSettings grew past its size class"
        );
    }
}
