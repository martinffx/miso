//! `Command`, the in-process envelope an Agent loop is sent, and Composer submissions. The wire
//! carries only its `Action`, which is in `protocol`.

pub(crate) mod submission;

use crate::agent::protocol::{Action, Message, ReplySender, RequestId};
use uuid::Uuid;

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
    /// Swap in inputs re-read from disk for future turns and tool calls (`/reload`).
    Reload(Box<crate::agent::reload::RootReload>),
    /// A message another loop delivers to this Subagent; `Message::from` says how its text is
    /// read. It carries no Client reply: the delivering side learns what became of it from the
    /// coordinator, not from this loop.
    Deliver(Message),
    /// Persist state and shut the agent down gracefully.
    Shutdown,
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
