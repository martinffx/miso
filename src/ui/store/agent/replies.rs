//! The Agent Store's pending replies: each Session-changing request keeps the receiver of its
//! reply. A per-frame drain settles the replies that arrived, and every settled reply to an
//! outcome-bearing request (submit, decision, answer, cancel) addressed to the root Session moves
//! a counter, so what reads the counter (the turn inputs) notices an outcome landed.

use super::{AgentState, AgentStore};
use crate::agent::protocol::{Action, Command, Reply, ReplySender, RequestId};
use crate::agent::types::Session;
use std::collections::HashMap;
use tokio::sync::oneshot::{self, error::TryRecvError};
use uuid::Uuid;

/// A request the Agent has not answered.
#[derive(Debug)]
struct Pending {
    receiver: oneshot::Receiver<Reply>,
    /// Whether the reply moves the counter: it says what became of the user's work (see
    /// `outcome_bearing`) and the request was addressed to the root Session. A reply to a request
    /// sent to a child settles but moves nothing, as a child's progress lapses no override.
    moves_counter: bool,
}

/// Whether the reply to `action` can change what the turn shows: it settles a submission, a
/// decision, an answer or a cancel. The reply to a setting, mode, model, rule or restoration
/// request settles its entry but moves no counter.
fn outcome_bearing(action: &Action) -> bool {
    match action {
        Action::SubmitComposer { .. }
        | Action::ToolApproval { .. }
        | Action::ToolResponse { .. }
        | Action::QuestionResponse(_)
        | Action::Cancel { .. } => true,
        Action::SetMode(_)
        | Action::SetModel(_)
        | Action::SetSetting(_)
        | Action::AddSessionShellRules(_)
        | Action::RemoveSessionShellRule(_)
        | Action::AcknowledgeRestoration { .. } => false,
    }
}

/// The receivers of the requests the UI sent and have no reply yet, by Request Id, and how many
/// outcome-bearing replies to the root have settled. A settled request keeps nothing: the steps
/// that will read replies (T7, T8, T10) add their storage with its reader and drop rule.
#[derive(Debug, Default)]
pub(super) struct PendingReplies {
    pending: HashMap<RequestId, Pending>,
    /// How many outcome-bearing replies to the root have settled.
    outcomes: u64,
}

impl PendingReplies {
    /// Settles every pending entry whose reply arrived or whose sender was dropped. Returns
    /// whether one that moves the counter did.
    fn drain(&mut self) -> bool {
        let before = self.outcomes;
        let mut outcomes = 0;
        self.pending
            .retain(|_, entry| match entry.receiver.try_recv() {
                Err(TryRecvError::Empty) => true,
                Ok(_) | Err(TryRecvError::Closed) => {
                    outcomes += u64::from(entry.moves_counter);
                    false
                }
            });
        self.outcomes += outcomes;
        self.outcomes != before
    }

    /// Settles every pending entry as failed.
    fn fail_all(&mut self) {
        let outcomes = self.pending.values().filter(|e| e.moves_counter).count();
        self.pending.clear();
        self.outcomes += outcomes as u64;
    }
}

/// Selector: how many outcome-bearing replies have settled. It only grows.
pub(crate) fn replies_settled(state: &AgentState) -> u64 {
    state.replies.outcomes
}

impl AgentStore {
    /// Sends `action` to Session `session_id` as a request under a fresh Request Id and keeps its
    /// reply receiver. Returns whether the request reached the Agent; a request that did not
    /// leaves no entry.
    pub(super) fn send_request(&mut self, session_id: Uuid, action: Action) -> bool {
        let Some(sink) = self.sink.as_ref() else {
            return false;
        };
        let to_root = self.select(Session::id).unwrap_or_default() == session_id;
        let moves_counter = to_root && outcome_bearing(&action);
        let request_id = Uuid::new_v4();
        let (reply, receiver) = ReplySender::channel();
        let command = Command::Request {
            request_id,
            session_id,
            reply,
            action,
        };
        if sink.send(command).is_err() {
            return false;
        }
        self.state.replies.pending.insert(
            request_id,
            Pending {
                receiver,
                moves_counter,
            },
        );
        true
    }

    /// The per-frame drain: settles the replies that arrived. Returns whether an outcome-bearing
    /// reply to the root settled.
    pub(crate) fn drain_replies(&mut self) -> bool {
        self.state.replies.drain()
    }

    /// The link closed: no reply will come, so every pending entry settles as failed.
    pub(crate) fn fail_pending_replies(&mut self) {
        self.state.replies.fail_all();
    }
}
