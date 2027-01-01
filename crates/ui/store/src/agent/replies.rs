//! The Agent Store's pending replies: each Session-changing request keeps the receiver of its
//! reply. A per-frame drain settles the replies that arrived and hands the steps what they act on
//! (the submission's reply, a refused Cancel, a refused decision or answer); a settled reply keeps
//! nothing. Every settled reply to an outcome-bearing request (submit, decision, answer, cancel)
//! addressed to the root Session also moves a counter, so what reads the counter (the turn
//! inputs) notices an outcome landed.

use super::{AgentState, AgentStore};
use miso_core::protocol::{Action, QuestionId, Reply, ReplySender, RequestId};
use miso_core::types::event::Rejection;
use miso_core::types::{ItemId, Session};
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
    /// What a step reads from the reply.
    watched: Watched,
}

/// The replies a step acts on when they settle.
#[derive(Debug, Clone, Copy)]
enum Watched {
    /// The reply to the submission `id`.
    Submission(Uuid),
    /// The reply to a Cancel to the root.
    Cancel,
    /// The reply to the decision on call `tool_item_id`.
    Decision(ItemId),
    /// The reply to the decision on review `review_id`, asked by the `plan` call `request`.
    PlanReview {
        review_id: Uuid,
        request: ItemId,
    },
    /// The reply to the answer to a question.
    Answer(QuestionId),
    /// The reply to a `SetAutoApproval` request to the root.
    AutoApproval,
    /// Failure text for a Model pick, including one refused before a fresh Session exists.
    Model,
    /// The reply to saving the `update` setting.
    SelfUpdateSetting,
    Nothing,
}

/// A decision or an answer the Agent refused: its prompt is offered again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptFailure {
    /// The decision on call `tool_item_id` was not applied.
    Decision {
        tool_item_id: ItemId,
        reason: Rejection,
    },
    /// The answer to question `id` was not applied.
    Answer { id: QuestionId, reason: Rejection },
    /// A refused decision or failed handoff leaves this version available for another choice.
    PlanReview {
        review_id: Uuid,
        /// The `plan` call that asked: a failure's reason is shown for it alone.
        request: ItemId,
        reason: String,
    },
}

/// What settled in one drain.
#[derive(Debug, Default)]
pub struct Settled {
    /// An outcome-bearing reply to the root settled.
    pub moved: bool,
    /// The reply to a submission, with the id the UI sent it under.
    pub submission: Option<(Uuid, Reply)>,
    /// A Cancel to the root was refused, so the turn it named keeps running.
    pub cancel_refused: bool,
    /// The decisions and answers the Agent refused, in the order their replies settled.
    pub prompt_failures: Vec<PromptFailure>,
    /// Accepted review decisions can retire a failed handoff even before the next publish.
    pub review_accepted: bool,
    /// Reasons `SetAutoApproval` requests were refused with `AutoApprovalUnavailable`.
    pub auto_approval_unavailable: Vec<String>,
    /// A failed CLI selection is private to the selecting Client.
    pub model_failure: Option<String>,
    /// Why the `update` setting was not saved.
    pub self_update_failure: Option<String>,
}

/// Whether the reply to `action` can change what the turn shows: it settles a submission, a
/// decision, an answer or a cancel. The reply to a setting, mode, model, rule or restoration
/// request settles its entry but moves no counter.
fn outcome_bearing(action: &Action) -> bool {
    match action {
        Action::SubmitComposer { .. }
        | Action::SubmitPiped { .. }
        | Action::SubmitShell { .. }
        | Action::ExternalPermission { .. }
        | Action::ToolApproval { .. }
        | Action::ToolResponse { .. }
        | Action::PlanDecision { .. }
        | Action::QuestionResponse(_)
        | Action::Cancel { .. } => true,
        Action::SetMode(_)
        | Action::SetModel(_)
        | Action::SetSetting(_)
        | Action::SetAutoApproval(_)
        | Action::AddSessionShellRules(_)
        | Action::RemoveSessionShellRule(_)
        | Action::RemoveSessionMcpRule(_)
        | Action::McpServer { .. }
        | Action::SetYolo(_)
        | Action::SendQueued
        | Action::AcknowledgeRestoration { .. } => false,
    }
}

/// The receivers of the requests the UI sent and have no reply yet, by Request Id, and how many
/// outcome-bearing replies to the root have settled. A settled request keeps nothing: the drain
/// hands the steps what they read in the frame it settles.
#[derive(Debug, Default)]
pub(super) struct PendingReplies {
    pending: HashMap<RequestId, Pending>,
    /// How many outcome-bearing replies to the root have settled.
    outcomes: u64,
}

impl PendingReplies {
    /// Settles every pending entry whose reply arrived or whose sender was dropped.
    fn drain(&mut self) -> Settled {
        let mut settled = Settled::default();
        self.pending
            .retain(|_, entry| match entry.receiver.try_recv() {
                Err(TryRecvError::Empty) => true,
                Ok(reply) => {
                    settled.moved |= entry.moves_counter;
                    match entry.watched {
                        Watched::Submission(id) => settled.submission = Some((id, reply)),
                        Watched::Cancel => {
                            settled.cancel_refused |= matches!(reply, Reply::Rejected { .. });
                        }
                        Watched::Decision(tool_item_id) => {
                            if let Reply::Rejected { reason } = reply {
                                settled.prompt_failures.push(PromptFailure::Decision {
                                    tool_item_id,
                                    reason,
                                });
                            }
                        }
                        Watched::PlanReview { review_id, request } => {
                            let reason = match reply {
                                Reply::Accepted { .. } => {
                                    settled.review_accepted = true;
                                    None
                                }
                                Reply::Rejected { reason } => Some(reason.to_string()),
                                Reply::Failed { message } => Some(message),
                            };
                            if let Some(reason) = reason {
                                settled.prompt_failures.push(PromptFailure::PlanReview {
                                    review_id,
                                    request,
                                    reason,
                                });
                            }
                        }
                        Watched::Answer(id) => {
                            if let Reply::Rejected { reason } = reply {
                                settled
                                    .prompt_failures
                                    .push(PromptFailure::Answer { id, reason });
                            }
                        }
                        Watched::AutoApproval => {
                            if let Reply::Rejected {
                                reason: Rejection::AutoApprovalUnavailable(reason),
                            } = reply
                            {
                                settled.auto_approval_unavailable.push(reason);
                            }
                        }
                        Watched::Model => match reply {
                            Reply::Accepted { .. } => {}
                            Reply::Rejected { reason } => {
                                settled.model_failure = Some(reason.to_string())
                            }
                            Reply::Failed { message } => settled.model_failure = Some(message),
                        },
                        Watched::SelfUpdateSetting => match reply {
                            Reply::Accepted { .. } => {}
                            Reply::Rejected { reason } => {
                                settled.self_update_failure = Some(reason.to_string())
                            }
                            Reply::Failed { message } => {
                                settled.self_update_failure = Some(message)
                            }
                        },
                        Watched::Nothing => {}
                    }
                    false
                }
                Err(TryRecvError::Closed) => {
                    settled.moved |= entry.moves_counter;
                    false
                }
            });
        self.outcomes += u64::from(settled.moved);
        settled
    }

    /// Settles every pending entry as failed.
    fn fail_all(&mut self) {
        let outcomes = self.pending.values().filter(|e| e.moves_counter).count();
        self.pending.clear();
        self.outcomes += outcomes as u64;
    }
}

/// Selector: how many outcome-bearing replies have settled. It only grows.
pub fn replies_settled(state: &AgentState) -> u64 {
    state.replies.outcomes
}

impl AgentStore {
    /// Sends `action` to Session `session_id` as a request under a fresh Request Id and keeps its
    /// reply receiver. `Err` when the request will never be answered — nothing was written, or the
    /// Daemon cannot be reached — so no reply entry is kept for it.
    pub(super) fn send_request(
        &mut self,
        session_id: Uuid,
        action: Action,
    ) -> Result<(), super::remote::Unanswered> {
        let to_root = self.select(Session::id).unwrap_or_default() == session_id;
        let moves_counter = to_root && outcome_bearing(&action);
        let watched = match &action {
            Action::SubmitComposer { submission_id, .. }
            | Action::SubmitPiped { submission_id, .. }
            | Action::SubmitShell { submission_id, .. } => Watched::Submission(*submission_id),
            Action::Cancel { .. } if to_root => Watched::Cancel,
            Action::ExternalPermission { request_id, .. } => Watched::Decision(*request_id),
            Action::ToolApproval { tool_item_id, .. } => Watched::Decision(*tool_item_id),
            Action::QuestionResponse(response) => Watched::Answer(response.id),
            Action::PlanDecision { review_id, .. } => self
                .root()
                .and_then(Session::plan_review)
                .map_or(Watched::Nothing, |plan| Watched::PlanReview {
                    review_id: *review_id,
                    request: plan.tool_item_id,
                }),
            Action::SetModel(_) | Action::SetSetting(miso_core::config::Setting::Model(_)) => {
                Watched::Model
            }
            Action::SetSetting(miso_core::config::Setting::SelfUpdate(_)) => {
                Watched::SelfUpdateSetting
            }
            Action::SetAutoApproval(_) => Watched::AutoApproval,
            _ => Watched::Nothing,
        };
        let request_id = Uuid::new_v4();
        let (reply, receiver) = ReplySender::channel();
        if let Some(unanswered) = self.remote.send(request_id, session_id, reply, action) {
            return Err(unanswered);
        }
        self.state.replies.pending.insert(
            request_id,
            Pending {
                receiver,
                moves_counter,
                watched,
            },
        );
        Ok(())
    }

    /// The per-frame drain: settles the replies that arrived and returns what the steps act on.
    pub fn drain_replies(&mut self) -> Settled {
        self.state.replies.drain()
    }

    /// The link closed: no reply will come, so every pending entry settles as failed.
    pub fn fail_pending_replies(&mut self) {
        self.state.replies.fail_all();
    }
}
