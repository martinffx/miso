//! The Agent Store's prompts slice: what waits on the user, in the order each Waiting Session
//! first waited, and what the Session does not state: the decisions and replies already sent, the
//! questions declined with nobody to hear it, and the failure text of a question the Agent did
//! not apply (including one the UI makes when the Agent is gone). Gated steps update it when the
//! prompts moved or a refused decision or answer settled; the new-Session step clears it.

use super::prompt_queue::{
    ItemState, Owner, PromptHead, PromptQueue, WaitingKind, waiting_sessions,
};
use super::{AgentState, AgentStore, PromptFailure, agent_gone};
use miso_core::protocol::{Action, Decision, QuestionId, QuestionResponse};
use miso_core::question::QuestionReply;
use miso_core::types::{ItemId, PlanDecision};
use std::collections::HashMap;
use uuid::Uuid;

/// The precise draft displayed in a terminal frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReviewKey {
    pub session_id: Uuid,
    pub review_id: Uuid,
}

/// What the Agent Store knows of the prompts.
#[derive(Debug, Clone, Default)]
pub(super) struct Prompts {
    queue: PromptQueue,
    /// A question was declined with the Agent gone: nothing shows until a new Session, so a
    /// later session's prompt cannot take the keys and Ctrl-C reaches exit.
    silenced: bool,
    /// The failure text of each question the Agent did not apply, until it is sent again.
    failures: HashMap<ItemId, String>,
}

impl Prompts {
    /// The queue, unless a declined question silenced the prompts.
    fn shown(&self) -> Option<&PromptQueue> {
        (!self.silenced).then_some(&self.queue)
    }

    fn head(&self) -> Option<PromptHead> {
        self.shown()?.head()
    }

    fn waiting_kind(&self) -> Option<WaitingKind> {
        self.shown()?.waiting_kind()
    }

    fn sessions_waiting(&self) -> usize {
        self.shown().map_or(0, PromptQueue::sessions_waiting)
    }
}

/// What became of a reply to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyOutcome {
    /// It is not the open question on screen: nothing happened.
    Refused,
    /// It reached the Agent and is marked sent.
    Sent,
    /// The question was declined with the Agent gone: it is hidden, silently.
    Dismissed,
    /// It could not reach the Agent: the question is offered again with the channel-closed error,
    /// and hidden too when the reply declined it.
    Failed { declined: bool },
}

/// Selector: the Waiting Session to prompt for, with each item marked sent or open. None while
/// the Daemon is stopped: nothing could answer a prompt, and one holding the keys would keep the
/// user out of the Composer. The next Snapshot restores what waits.
pub fn prompt_head(state: &AgentState) -> Option<PromptHead> {
    (!state.stopped).then(|| state.prompts.head()).flatten()
}

/// Selector: what the head Waiting Session shows first, an approval or a question. O(1) and
/// copies nothing, unlike [`prompt_head`]. None while the Daemon is stopped.
pub fn waiting_kind(state: &AgentState) -> Option<WaitingKind> {
    (!state.stopped)
        .then(|| state.prompts.waiting_kind())
        .flatten()
}

/// Selector: a prompt still waits on the user. An answer already sent no longer counts, so the
/// UI shows work again before the Agent applies it. None waits while the Daemon is stopped.
pub fn waits_on_user(state: &AgentState) -> bool {
    !state.stopped
        && state
            .prompts
            .shown()
            .is_some_and(PromptQueue::waits_on_user)
}

/// Selector: how many Waiting Sessions have something to show. None while the Daemon is stopped.
pub fn sessions_waiting(state: &AgentState) -> usize {
    if state.stopped {
        0
    } else {
        state.prompts.sessions_waiting()
    }
}

/// Selector: why the Agent did not apply the reply to question `id`, until it is sent again.
pub fn question_failure(state: &AgentState, id: ItemId) -> Option<&str> {
    state.prompts.failures.get(&id).map(String::as_str)
}

impl AgentStore {
    /// Identify the version in the queue without scanning the turn or copying Markdown.
    pub fn shown_plan_review(&self) -> Option<(ReviewKey, ItemState)> {
        let (review_id, state) = self.state.prompts.shown()?.review()?;
        Some((
            ReviewKey {
                session_id: self.root()?.id(),
                review_id,
            },
            state,
        ))
    }

    /// Reject a key for a superseded frame or a decision already in flight.
    pub fn decide_plan(&mut self, key: ReviewKey, decision: PlanDecision) {
        let Some((shown, state)) = self.shown_plan_review() else {
            return;
        };
        if shown != key {
            return;
        }
        if self.is_closed() && matches!(decision, PlanDecision::Dismiss) {
            self.state.prompts.silenced = true;
            return;
        }
        if state != ItemState::Open {
            return;
        }
        let ReviewKey {
            session_id,
            review_id,
        } = key;
        if self.dispatch_to(
            session_id,
            Action::PlanDecision {
                session_id,
                review_id,
                decision,
            },
        ) {
            self.state.prompts.queue.mark_sent(review_id);
        }
    }

    /// Reads what waits from the pinned root and its children. Idempotent.
    pub fn observe_prompts(&mut self) {
        let AgentState { root, prompts, .. } = &mut self.state;
        let waiting = root
            .as_ref()
            .map(|root| {
                waiting_sessions(root, root.live().children().iter().map(|(_, child)| child))
            })
            .unwrap_or_default();
        prompts.queue.observe(waiting);
        let queue = &prompts.queue;
        prompts.failures.retain(|id, _| queue.lists(*id));
    }

    /// Forgets every waiting prompt, sent mark, dismissal and failure, as a new Session starts.
    pub fn clear_prompts(&mut self) {
        self.state.prompts = Prompts::default();
    }

    /// Offers again each prompt a refusal or failed plan handoff names: a refused decision or answer is no
    /// longer sent, and a refused answer keeps the reason as its failure text.
    pub fn reopen_prompts(&mut self, failures: &[PromptFailure]) {
        let prompts = &mut self.state.prompts;
        for failure in failures {
            match failure {
                PromptFailure::Decision { tool_item_id, .. } => prompts.queue.reject(*tool_item_id),
                PromptFailure::PlanReview { review_id, .. } => prompts.queue.reject(*review_id),
                PromptFailure::Answer { id, reason } => {
                    prompts.queue.reject(id.tool_item_id);
                    prompts.failures.insert(id.tool_item_id, reason.to_string());
                }
            }
        }
    }

    /// Recheck the request on the current head. Either a remote decision or a
    /// cancelled prompt can invalidate the option the last frame showed.
    pub fn answer_external(&mut self, id: ItemId, option_id: Option<String>) -> bool {
        let Some(head) = self.state.prompts.head() else {
            return false;
        };
        if !head.external.iter().any(|(request, state)| {
            request.id == id
                && *state == ItemState::Open
                && option_id
                    .as_ref()
                    .is_none_or(|id| request.options.iter().any(|option| &option.id == id))
        }) {
            return false;
        }
        let (Owner::Root(session_id) | Owner::Child(session_id)) = head.owner;
        let sent = self.dispatch_to(
            session_id,
            Action::ExternalPermission {
                request_id: id,
                option_id,
            },
        );
        if sent {
            self.state.prompts.queue.mark_sent(id);
        }
        sent
    }

    /// Sends the user's `decision` for call `id`, scoped to the session that owns the head, and
    /// marks it sent. Refused (false) unless `id` is an open call of the head, or when the Agent
    /// cannot be reached.
    pub fn decide(&mut self, id: ItemId, decision: Decision) -> bool {
        let Some(head) = self.state.prompts.head() else {
            return false;
        };
        let open = head
            .calls
            .iter()
            .any(|(call, state)| call.tool_item_id == id && *state == ItemState::Open);
        if !open {
            return false;
        }
        let (Owner::Root(session_id) | Owner::Child(session_id)) = head.owner;
        let sent = self.dispatch_to(
            session_id,
            Action::ToolApproval {
                tool_item_id: id,
                decision,
            },
        );
        if sent {
            self.state.prompts.queue.mark_sent(id);
        }
        sent
    }

    /// Sends the user's reply to the question on screen. Only the open question the head shows
    /// takes a reply. Declined with the Agent gone, it hides silently; otherwise a reply that
    /// cannot be sent offers the question again.
    pub fn reply(&mut self, response: QuestionResponse) -> ReplyOutcome {
        let id = response.id;
        let open = self.state.prompts.head().is_some_and(|head| {
            head.shown_question()
                .is_some_and(|(question, state)| question.id == id && *state == ItemState::Open)
        });
        if !open {
            return ReplyOutcome::Refused;
        }
        let declined = matches!(response.reply, QuestionReply::Declined {});
        if agent_gone(&self.state) && declined {
            self.state.prompts.silenced = true;
            return ReplyOutcome::Dismissed;
        }
        if self.dispatch(Action::QuestionResponse(response)) {
            self.state.prompts.queue.mark_sent(id.tool_item_id);
            self.state.prompts.failures.remove(&id.tool_item_id);
            return ReplyOutcome::Sent;
        }
        self.fail_question(id, super::AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
        // A failed send means the Agent loop ended, so nothing more will answer a declined prompt.
        self.state.prompts.silenced |= declined;
        ReplyOutcome::Failed { declined }
    }

    /// Offers question `id` again with `error`: it is no longer sent.
    pub fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.state.prompts.queue.reject(id.tool_item_id);
        self.state
            .prompts
            .failures
            .insert(id.tool_item_id, error.to_owned());
    }
}

#[cfg(test)]
mod tests;
