//! The Agent Store's prompts slice: what waits on the user, in the order each Waiting Session
//! first waited, and what the Session does not state: the decisions and replies already sent, the
//! questions declined with nobody to hear it, and the failure text of a question the Agent did
//! not apply (including one the UI makes when the Agent is gone). Gated steps update it when the
//! prompts or the prompt failures moved; the new-Session step clears it.

use super::prompt_queue::{
    ItemState, Owner, PromptHead, PromptQueue, WaitingKind, waiting_sessions,
};
use super::{AgentState, AgentStore, agent_gone};
use crate::agent::protocol::{Command, Decision, QuestionId, QuestionResponse};
use crate::agent::question::QuestionReply;
use crate::agent::types::{ItemId, PromptFailure, PromptKey};
use std::collections::HashMap;
use std::sync::Arc;

/// What the Agent Store knows of the prompts.
#[derive(Debug, Clone, Default)]
pub(super) struct Prompts {
    queue: PromptQueue,
    /// A question was declined with the Agent gone: nothing shows until a new Session, so a
    /// later session's prompt cannot take the keys and Ctrl-C reaches exit.
    silenced: bool,
    /// The failure text of each question the Agent did not apply, until it is sent again.
    failures: HashMap<ItemId, String>,
    /// The prompt failures already offered, by prompt. Not reset by a new Session: an entry the
    /// new root does not list is dropped on the next offer.
    reported: HashMap<PromptKey, Arc<PromptFailure>>,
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
pub(crate) enum ReplyOutcome {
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

/// Selector: the Waiting Session to prompt for, with each item marked sent or open.
pub(crate) fn prompt_head(state: &AgentState) -> Option<PromptHead> {
    state.prompts.head()
}

/// Selector: what the head Waiting Session shows first, an approval or a question. O(1) and
/// copies nothing, unlike [`prompt_head`].
pub(crate) fn waiting_kind(state: &AgentState) -> Option<WaitingKind> {
    state.prompts.waiting_kind()
}

/// Selector: how many Waiting Sessions have something to show.
pub(crate) fn sessions_waiting(state: &AgentState) -> usize {
    state.prompts.sessions_waiting()
}

/// Selector: why the Agent did not apply the reply to question `id`, until it is sent again.
pub(crate) fn question_failure(state: &AgentState, id: ItemId) -> Option<&str> {
    state.prompts.failures.get(&id).map(String::as_str)
}

impl AgentStore {
    /// Reads what waits from the pinned root and its children. Idempotent.
    pub(crate) fn observe_prompts(&mut self) {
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
    pub(crate) fn clear_prompts(&mut self) {
        let reported = std::mem::take(&mut self.state.prompts.reported);
        self.state.prompts = Prompts {
            reported,
            ..Prompts::default()
        };
    }

    /// The prompt failures of the pinned root and its children not offered before, each applied:
    /// a rejected decision or a failed reply is no longer sent, and a failed reply keeps its
    /// text. The root's refusal of a child's approval and the child's own rejection can name the
    /// same prompt; the root's entry wins. An entry is offered once, when its pointer differs
    /// from the one handled, so frames that see it again or skip versions neither repeat nor lose
    /// it.
    pub(crate) fn take_prompt_failures(&mut self) -> Vec<(PromptKey, Arc<PromptFailure>)> {
        let AgentState { root, prompts, .. } = &mut self.state;
        let Some(root) = root.as_ref() else {
            return Vec::new();
        };
        let live = root.live();
        let mut offered = HashMap::new();
        for (key, failure) in live.prompt_failures().iter().chain(
            live.children()
                .iter()
                .flat_map(|(_, child)| child.live().prompt_failures().iter()),
        ) {
            offered.entry(*key).or_insert(failure);
        }
        prompts.reported.retain(|key, _| offered.contains_key(key));
        let mut fresh = Vec::new();
        for (key, failure) in offered {
            if prompts
                .reported
                .get(&key)
                .is_some_and(|handled| Arc::ptr_eq(handled, failure))
            {
                continue;
            }
            prompts.reported.insert(key, Arc::clone(failure));
            prompts.queue.reject(key.tool_item_id);
            if let PromptFailure::Question(error) = &**failure {
                prompts.failures.insert(key.tool_item_id, error.to_string());
            }
            fresh.push((key, Arc::clone(failure)));
        }
        fresh
    }

    /// Sends the user's `decision` for call `id`, scoped to the session that owns the head, and
    /// marks it sent. Refused (false) unless `id` is an open call of the head, or when the Agent
    /// cannot be reached.
    pub(crate) fn decide(&mut self, id: ItemId, decision: Decision) -> bool {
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
        let command = scoped_to(
            head.owner,
            Command::ToolApproval {
                tool_item_id: id,
                decision,
            },
        );
        let sent = self.dispatch(command);
        if sent {
            self.state.prompts.queue.mark_sent(id);
        }
        sent
    }

    /// Sends the user's reply to the question on screen. Only the open question the head shows
    /// takes a reply. Declined with the Agent gone, it hides silently; otherwise a reply that
    /// cannot be sent offers the question again.
    pub(crate) fn reply(&mut self, response: QuestionResponse) -> ReplyOutcome {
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
        if self.dispatch(Command::QuestionResponse(response)) {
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
    pub(crate) fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.state.prompts.queue.reject(id.tool_item_id);
        self.state
            .prompts
            .failures
            .insert(id.tool_item_id, error.to_owned());
    }
}

/// Wraps `command` so it reaches the loop of the session that owns the prompt.
fn scoped_to(owner: Owner, command: Command) -> Command {
    let (Owner::Root(session_id) | Owner::Child(session_id)) = owner;
    Command::SessionCommand {
        session_id,
        command: Box::new(command),
    }
}

#[cfg(test)]
mod tests;
