//! `Command`, the in-process envelope an Agent loop is sent, and Composer submissions. The wire
//! carries only its `Action`, which is in `protocol`.

pub(crate) mod submission;

use miso_core::protocol::{Action, Message, ReplySender, RequestId};
use miso_core::session_log::LogLine;
use miso_core::session_log::Seq;
use miso_core::types::{LiveState, Session};
use miso_session::{Attachment, LogError, SessionStoreError};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

/// Where `Command::Read` is answered.
pub type ReadReply = UnboundedSender<Result<Read, ReadError>>;

/// Where `Command::Lines` is answered.
pub type LinesReply = UnboundedSender<Result<Vec<LogLine>, ReadError>>;

/// A Session as the loop that owns it gives it out.
pub enum Read {
    /// A Session with a loop: its updates, started on a snapshot of it (`Start::Snapshot`).
    Followed(Followed),
    /// A Subagent with none: what its log holds as of `seq`, and the live state beside it.
    Stored {
        seq: Seq,
        session: Arc<Session>,
        live: Box<LiveState>,
    },
}

/// An `Attachment` behind a trait object, so that `Send` for a loop's futures is not derived
/// through `SessionUpdate`'s whole Session graph, which overflows the compiler's recursion limit.
pub struct Followed(Box<dyn FnOnce() -> Attachment + Send>);

impl Followed {
    pub fn new(attachment: Attachment) -> Self {
        Self(Box::new(move || attachment))
    }

    pub fn attachment(self) -> Attachment {
        (self.0)()
    }
}

/// Why a Session could not be read, with what failed.
#[derive(Debug, Clone)]
pub enum ReadError {
    NotFound(String),
    /// Its log cannot be parsed or validated.
    Corrupt(String),
    Io(String),
}

impl From<SessionStoreError> for ReadError {
    fn from(error: SessionStoreError) -> Self {
        let message = error.to_string();
        match error {
            SessionStoreError::NotFound { .. } => Self::NotFound(message),
            SessionStoreError::Parse(_)
            | SessionStoreError::Validation(_)
            | SessionStoreError::UnsupportedFormat { .. }
            | SessionStoreError::OnlyUnsupportedSessions { .. } => Self::Corrupt(message),
            SessionStoreError::Io(_) => Self::Io(message),
        }
    }
}

impl From<LogError> for ReadError {
    fn from(error: LogError) -> Self {
        SessionStoreError::from(error).into()
    }
}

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
    /// Asks a root for Session `session_id`, its own or a Subagent's: the loop that owns it takes
    /// what it holds and the start of its updates in one step. A loop that ends first may drop it
    /// unanswered.
    Read { session_id: Uuid, reply: ReadReply },
    /// Asks a root for every line the log of its finished Subagent `session_id` holds.
    Lines { session_id: Uuid, reply: LinesReply },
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
    use super::*;
    use miso_core::config::ModelId;
    use miso_core::protocol::{Decision, McpServerChange, Sender};
    use miso_core::types::{CallSettings, UserMessage};

    #[test]
    fn command_variants_exist() {
        let _ = Action::SubmitComposer {
            submission_id: Uuid::nil(),
            text: "/help".to_string(),
        };
        let _ = Action::SubmitShell {
            submission_id: Uuid::nil(),
            command: "ls".to_string(),
        };
        let _ = Action::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: Box::new(UserMessage::new("hello")),
        };
        let _ = Action::ToolApproval {
            tool_item_id: Uuid::nil(),
            decision: Decision::Approve { note: None },
        };
        let _ = Action::Cancel {
            turn_id: Uuid::nil(),
        };
        let _ = Action::SetModel(ModelId::from_legacy(
            miso_core::config::ProviderId::new("openai").unwrap(),
            "gpt-test",
        ));
        let _ = Action::SetMode("plan".to_string());
        let _ = Action::SetSetting(miso_core::config::Setting::Theme("dracula".to_string()));
        let _ = Action::SetAutoApproval(true);
        let _ = Action::SetAutoApproval(false);
        let rule =
            miso_core::shell_permissions::PermissionRule::try_from("ls *".to_owned()).unwrap();
        let _ = Action::AddSessionShellRules(vec![rule.clone()]);
        let _ = Action::RemoveSessionShellRule(rule);
        let _ = Action::RemoveSessionMcpRule(
            miso_core::mcp_permissions::McpRule::try_from("docs/search".to_owned()).unwrap(),
        );
        let _ = Action::McpServer {
            name: "docs".to_owned().try_into().unwrap(),
            change: McpServerChange::Reconnect,
        };
        let _ = Action::SetYolo(true);
        let (reply, _receiver) = ReplySender::channel();
        let _ = Command::Request {
            request_id: Uuid::nil(),
            session_id: Uuid::nil(),
            reply,
            action: Action::Cancel {
                turn_id: Uuid::nil(),
            },
        };
        let _ = Command::Deliver(Message {
            id: Uuid::nil(),
            text: "hello".into(),
            from: Sender::User { skill: None },
        });
        let _ = Command::Shutdown;
        let _ = Command::Clear;
    }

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
