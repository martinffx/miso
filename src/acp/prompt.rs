//! When a prompt has ended, and how. Pure: events in (the lines the Daemon wrote, replies, the
//! Session as folded), answers out; no IO, and the caller owns the ACP side.
//!
//! A user item is ours when its log line carries the request id of one of our prompts, whether
//! the line arrives before the reply or after it. A prompt ends once its item has been taken up
//! and the whole Session has settled: no queued turn, no open turn (a call parked on an approval
//! or question keeps its turn open), no Subagent unfinished and no Delegated Result waiting to
//! be answered. `Session::is_executing` is not the test: it ignores parked calls.
//!
//! The Daemon sends one commit in pieces, and the loop commits one step before the next, so the
//! Session is sometimes settled for a moment between two steps. What closes each such gap:
//! - A commit split around its deltas ends in a line with `end` set: until it has, `settled` is
//!   false.
//! - A User Turn goes Done and its Assistant Turn starts in one commit, but the start is a delta
//!   sent after the line. A Delegated Result goes Accepted the same way. Until an Assistant Turn
//!   follows the last of either, `settled` is false.
//! - A child's result is imported, as a line, before its `ChildEnded`; an unfinished Subagent
//!   is one the root has not ended, so the result holds the prompt from there on.
//! - A Subagent is announced after the `spawn_agent` receipt, but the turn that spawned it stays
//!   open until its continuation finishes, which cannot happen before the announcement.
//!
//! An interrupted turn ends the prompt like a finished one. T11 reads how it was interrupted,
//! and must also meet this ordering: a stream that fails after it was taken up interrupts its
//! turn in one commit and reports the error in the next.

use std::collections::HashSet;
use std::sync::Arc;

use super::sent::UserKey;
use crate::agent::protocol::{AgentError, Outcome, Reply, RequestId};
use crate::agent::types::event::SessionEvent;
use crate::agent::types::{
    ResultDeliveryState, RunOutcome, Session, Turn, TurnId, TurnStatus, UserTurn, UserTurnStatus,
};
use crate::session_store::log::LogLine;

/// How a prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Finished,
    /// A JSON-RPC error with this message.
    Failed(String),
}

struct Prompt {
    id: RequestId,
    /// The live error when the prompt was sent: it is not this prompt's.
    stale_error: Option<Arc<AgentError>>,
    /// The user items its lines created, in order.
    items: Vec<UserKey>,
    /// Ended by its reply alone.
    ended: Option<Answer>,
}

/// The prompts of one thread: those open, and every item they ever sent.
#[derive(Default)]
pub(super) struct Prompts {
    open: Vec<Prompt>,
    /// Every request id this thread sent, for lines that arrive after its prompt has ended.
    requests: HashSet<RequestId>,
    ours: HashSet<UserKey>,
    /// The last line seen did not end its commit.
    mid_commit: bool,
}

impl Prompts {
    /// A prompt sent under `id`, before the request leaves, so no line can come first.
    pub(super) fn begin(&mut self, id: RequestId, root: &Session) {
        self.requests.insert(id);
        self.open.push(Prompt {
            id,
            stale_error: root.live().error().cloned(),
            items: Vec::new(),
            ended: None,
        });
    }

    /// The user items the editor sent itself, which are never echoed back.
    pub(super) fn ours(&self) -> &HashSet<UserKey> {
        &self.ours
    }

    /// Lines the root wrote, seen before they are folded into `root`: the items that the lines of
    /// our requests add to a User Turn are ours.
    pub(super) fn lines(&mut self, lines: &[LogLine], root: &Session) {
        if let Some(last) = lines.last() {
            self.mid_commit = !last.end;
        }
        for line in lines {
            let (Some(request), SessionEvent::TurnUpserted { turn, .. }) =
                (line.request_id, &line.event)
            else {
                continue;
            };
            let Some((turn, count)) = turn.user_items() else {
                continue;
            };
            if !self.requests.contains(&request) {
                continue;
            }
            let held = user_turn(root, turn).map_or(0, |held| held.items().len());
            for index in held..count {
                let key = UserKey { turn, index };
                if self.ours.insert(key)
                    && let Some(prompt) = self.open.iter_mut().find(|prompt| prompt.id == request)
                {
                    prompt.items.push(key);
                }
            }
        }
    }

    /// The Daemon's reply to request `id`. A refused or unsaved submission ends its prompt; one
    /// that ran no turn (a built-in) has nothing to wait for.
    pub(super) fn replied(&mut self, id: RequestId, reply: &Reply) {
        let ended = match reply {
            Reply::Rejected { reason } => Answer::Failed(reason.to_string()),
            Reply::Failed { message } => Answer::Failed(message.clone()),
            Reply::Accepted {
                outcome: Some(outcome),
                ..
            } if *outcome != Outcome::UserTurn => Answer::Finished,
            Reply::Accepted { .. } => return,
        };
        self.end(id, ended);
    }

    /// The Daemon refused request `id`.
    pub(super) fn refused(&mut self, id: RequestId, message: String) {
        self.end(id, Answer::Failed(message));
    }

    fn end(&mut self, id: RequestId, answer: Answer) {
        if let Some(prompt) = self.open.iter_mut().find(|prompt| prompt.id == id) {
            prompt.ended.get_or_insert(answer);
        }
    }

    /// The prompts that have ended, in the order they were sent, given the Session as it is now.
    pub(super) fn settle(
        &mut self,
        root: &Session,
        subagents_unfinished: bool,
    ) -> Vec<(RequestId, Answer)> {
        let held = self.mid_commit || subagents_unfinished;
        let mut answers = Vec::new();
        let mut waiting = Vec::new();
        for prompt in std::mem::take(&mut self.open) {
            match prompt.answer(root, held) {
                Some(answer) => answers.push((prompt.id, answer)),
                None => waiting.push(prompt),
            }
        }
        self.open = waiting;
        answers
    }

    /// Ends every prompt open with `reason`, as a thread that failed does.
    pub(super) fn fail_all(&mut self, reason: &str) -> Vec<(RequestId, Answer)> {
        self.open
            .drain(..)
            .map(|prompt| (prompt.id, Answer::Failed(reason.to_owned())))
            .collect()
    }
}

impl Prompt {
    fn answer(&self, root: &Session, held: bool) -> Option<Answer> {
        if let Some(ended) = &self.ended {
            return Some(ended.clone());
        }
        // Not this prompt's own failure to wait out: an error ends the turn.
        if let Some(error) = root.live().error()
            && !self
                .stale_error
                .as_ref()
                .is_some_and(|stale| Arc::ptr_eq(stale, error))
        {
            return Some(Answer::Failed(error.to_string()));
        }
        let first = self.items.first()?.turn;
        if user_turn(root, first).is_none() {
            return Some(Answer::Failed(withdrawn(root)));
        }
        (!held && settled(root, first)).then_some(Answer::Finished)
    }
}

/// Why a prompt's turn is gone: it was taken back, with the files or Skills that could not be
/// loaded when the Agent says so.
fn withdrawn(root: &Session) -> String {
    let tokens: Vec<String> = root
        .live()
        .preparation_failures()
        .iter()
        .map(|failure| failure.token.clone())
        .collect();
    if tokens.is_empty() {
        "the message could not be prepared".into()
    } else {
        format!("could not load {}", tokens.join(", "))
    }
}

/// The latest User Turn `id` of `root`; turns are looked up from the end, where the new ones are.
fn user_turn(root: &Session, id: TurnId) -> Option<&UserTurn> {
    root.turns()
        .iter()
        .rev()
        .filter_map(|turn| turn.as_user())
        .find(|user| user.id() == id)
}

/// Whether nothing of `root` is still to run, for a prompt whose first item is in turn `first`.
fn settled(root: &Session, first: TurnId) -> bool {
    // Set from a Done User Turn or an Accepted Delegated Result at or after `first` until an
    // Assistant Turn follows it.
    let mut starting = false;
    let mut from_first = false;
    for turn in root.turns() {
        from_first |= turn.id() == first;
        match &**turn {
            Turn::User(user) => match user.status() {
                UserTurnStatus::Pending
                | UserTurnStatus::Materializing
                | UserTurnStatus::Ready
                | UserTurnStatus::Submitting => return false,
                UserTurnStatus::Done => starting |= from_first,
                // A User Shell Call that ran, which starts a call only when the loop says so.
                UserTurnStatus::Recorded => {}
            },
            Turn::Assistant(assistant) => match assistant.status() {
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => return false,
                TurnStatus::Finalized | TurnStatus::Interrupted => starting = false,
            },
            Turn::DelegatedResult(result) => {
                let result = result.attribution();
                match result.delivery {
                    ResultDeliveryState::Submitting => return false,
                    // The loop delivers a completed or failed result unasked, as
                    // `select_child_results` does; a cancelled one waits for the next prompt.
                    ResultDeliveryState::Pending
                        if matches!(
                            result.outcome,
                            RunOutcome::Completed { .. } | RunOutcome::Failed { .. }
                        ) =>
                    {
                        return false;
                    }
                    ResultDeliveryState::Pending => {}
                    ResultDeliveryState::Accepted => starting |= from_first,
                }
            }
            Turn::Summary(_) => {}
        }
    }
    !starting
}

#[cfg(test)]
mod tests;
