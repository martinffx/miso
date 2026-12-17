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
//! How it ended is read from the last Assistant Turn once the Session has settled, because steering
//! also leaves Interrupted turns. An Interrupted last turn is `cancelled` when a request that is
//! none of our prompts (a Cancel, by us or another Client) interrupted it. A stream that fails or
//! ends after it was taken up interrupts the turn with no request behind it, and reports its error,
//! if any, in a later commit: that is a failure, whose reason is waited for until `quiet`.
//! The same holds for a User Turn or Delegated Result that falls back from Submitting to the queue:
//! it no longer holds the prompt.

use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use self::read::{
    awaiting_settled, delivery, interrupted_between, last_assistant_after, latest_turn, settled,
    taken_up, user_turn, wording,
};

use super::sent::UserKey;
use crate::agent::protocol::{AgentError, Outcome, Reply, RequestId, SubmissionId};
use crate::agent::types::event::{Rejection, SessionEvent};
use crate::agent::types::{
    ResultDeliveryState, Session, Turn, TurnId, TurnStatus, UserTurn, UserTurnStatus,
};
use crate::session_store::log::LogLine;

const CALL_FAILED: &str = "the model call failed before it started";
const ENDED_EARLY: &str = "the model's response ended early";
const NOT_PREPARED: &str = "the message could not be prepared";

/// How a prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    Finished,
    Cancelled,
    /// A JSON-RPC error with this message.
    Failed(String),
}

struct Prompt {
    id: RequestId,
    /// The live error when the prompt was sent: it is not this prompt's.
    stale_error: Option<Arc<AgentError>>,
    /// The preparation failures when the prompt was sent, likewise.
    stale_preparation: Option<SubmissionId>,
    /// The user items its lines created, in order.
    items: Vec<UserKey>,
    /// Ended by its reply alone, or by a Cancel of ours.
    ended: Option<Answer>,
    /// Its turn fell back from Submitting to the queue, or was taken back, or a Delegated Result
    /// it waited for did; whether a Cancel did it.
    fell: Option<bool>,
}

/// A Cancel of ours in flight.
struct Cancel {
    /// The turn it names.
    named: TurnId,
    /// The prompts it stops if accepted.
    stopped: Vec<RequestId>,
    /// A prompt was sent after it, which it must not stop.
    later: bool,
}

/// Where one prompt stands.
enum Verdict {
    Done(Answer),
    Open,
    /// Stopped with no Cancel behind it: a failure, whose reason may still come.
    Unexplained,
}

/// The prompts of one thread: those open, and every item they ever sent.
#[derive(Default)]
pub(super) struct Prompts {
    open: Vec<Prompt>,
    /// Every request id this thread sent as a prompt, for lines that arrive after it has ended.
    requests: HashSet<RequestId>,
    ours: HashSet<UserKey>,
    /// The last line seen did not end its commit.
    mid_commit: bool,
    /// Our Cancels not yet answered.
    cancels: HashMap<RequestId, Cancel>,
    /// A Cancel the Daemon refused because its turn had moved, to be sent again.
    retry: Option<Cancel>,
    /// The Assistant Turns a Cancel interrupted.
    cancelled: HashSet<TurnId>,
    /// The Delegated Results that went back to Pending without being delivered.
    undelivered: HashSet<TurnId>,
    /// The Pending Restorations already acknowledged.
    acknowledged: HashSet<TurnId>,
    /// Nothing more came for a while: stop waiting for a reason.
    quiet: bool,
    /// A prompt is stopped and waits for its reason.
    unexplained: bool,
}

impl Prompts {
    /// A prompt sent under `id`, before the request leaves, so no line can come first.
    pub(super) fn begin(&mut self, id: RequestId, root: &Session) {
        self.requests.insert(id);
        for cancel in self.cancels.values_mut() {
            cancel.later = true;
        }
        self.open.push(Prompt {
            id,
            stale_error: root.live().error().cloned(),
            stale_preparation: root.live().preparation_submission(),
            items: Vec::new(),
            ended: None,
            fell: None,
        });
    }

    pub(super) fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// The user items the editor sent itself, which are never echoed back.
    pub(super) fn ours(&self) -> &HashSet<UserKey> {
        &self.ours
    }

    /// Lines the root wrote, folded from `before` into `after`: the items that the lines of our
    /// requests add to a User Turn are ours, and what the lines of another request did to the
    /// turns of an open prompt is a stop.
    pub(super) fn committed(&mut self, lines: &[LogLine], before: &Session, after: &Session) {
        if let Some(last) = lines.last() {
            self.mid_commit = !last.end;
        }
        self.claim(lines, before);
        if !self.open.is_empty() {
            self.stops(lines, before, after);
        }
    }

    fn claim(&mut self, lines: &[LogLine], before: &Session) {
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
            let held = user_turn(before, turn).map_or(0, |held| held.items().len());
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

    /// A request that is none of our prompts moves turns only by stopping them (a Cancel, by us or
    /// another Client). Without one, a turn that falls back or is taken back was failed.
    fn stops(&mut self, lines: &[LogLine], before: &Session, after: &Session) {
        let cancel = lines.iter().any(|line| {
            line.request_id
                .is_some_and(|id| !self.requests.contains(&id))
        });
        // Only a decision or steering ends a turn whose calls have all settled, so that is not a
        // Cancel, which finds something to cancel.
        if cancel
            && !awaiting_settled(before)
            && let Some(turn) = interrupted_between(before, after)
        {
            self.cancelled.insert(turn);
            // It stops the prompts that were taken up, and not those still queued behind.
            for prompt in &mut self.open {
                let taken = prompt
                    .items
                    .first()
                    .and_then(|key| user_turn(before, key.turn))
                    .is_some_and(|turn| taken_up(turn.status()));
                if taken {
                    prompt.ended.get_or_insert(Answer::Cancelled);
                }
            }
        }
        for prompt in &mut self.open {
            let Some(first) = prompt.items.first() else {
                continue;
            };
            let was = user_turn(before, first.turn).map(UserTurn::status);
            let now = user_turn(after, first.turn).map(UserTurn::status);
            if matches!(
                (was, now),
                (
                    Some(UserTurnStatus::Submitting),
                    Some(UserTurnStatus::Pending | UserTurnStatus::Ready)
                ) | (
                    Some(UserTurnStatus::Pending | UserTurnStatus::Materializing),
                    None
                )
            ) {
                prompt.fell = Some(cancel);
            }
        }
        if lines
            .iter()
            .any(|line| matches!(line.event, SessionEvent::TurnUpserted { .. }))
        {
            self.results_fell_back(cancel, before, after);
        }
    }

    /// Results delivered in `before` and back to Pending in `after` no longer hold the prompts
    /// that were waiting for their answer.
    fn results_fell_back(&mut self, cancel: bool, before: &Session, after: &Session) {
        for turn in before.turns().iter().rev() {
            let Turn::DelegatedResult(result) = &**turn else {
                continue;
            };
            if result.attribution().delivery != ResultDeliveryState::Submitting
                || delivery(after, turn.id()) != Some(ResultDeliveryState::Pending)
            {
                continue;
            }
            self.undelivered.insert(turn.id());
            for prompt in &mut self.open {
                let first = prompt
                    .items
                    .first()
                    .and_then(|key| user_turn(after, key.turn));
                if first.is_some_and(|first| first.status() == UserTurnStatus::Done) {
                    prompt.fell.get_or_insert(cancel);
                }
            }
        }
    }

    /// The open prompts whose turn the loop has taken up, and not those still queued behind.
    fn taken_up<'a>(&'a self, root: &'a Session) -> impl Iterator<Item = &'a Prompt> {
        self.open
            .iter()
            .filter(|prompt| prompt.ended.is_none())
            .filter(|prompt| {
                prompt
                    .items
                    .first()
                    .and_then(|key| user_turn(root, key.turn))
                    .is_some_and(|turn| taken_up(turn.status()))
            })
    }

    /// Whether the loop is working on a prompt of this thread.
    pub(super) fn running_ours(&self, root: &Session) -> bool {
        self.taken_up(root).next().is_some()
    }

    /// Our Cancel `id` is being sent, naming the latest turn `root` has, which is returned. If it
    /// is accepted, it stops the prompts whose turn the loop has taken up, and not those still
    /// queued behind.
    pub(super) fn cancelling(&mut self, id: RequestId, root: &Session) -> TurnId {
        let named = latest_turn(root);
        let stopped = self.taken_up(root).map(|prompt| prompt.id).collect();
        self.cancels.insert(
            id,
            Cancel {
                named,
                stopped,
                later: false,
            },
        );
        named
    }

    /// Sends the Cancel again as `id`, if the Daemon refused the last because its turn had moved
    /// and a prompt it was to stop is still open. It names the turn that is latest now, and only
    /// when that differs from the one refused, so it ends; it never stops a prompt sent after the
    /// first. Returns the turn to name.
    pub(super) fn retry(&mut self, id: RequestId, root: &Session) -> Option<TurnId> {
        let mut cancel = self.retry.take()?;
        let named = latest_turn(root);
        if named == cancel.named {
            return None;
        }
        cancel.named = named;
        self.cancels.insert(id, cancel);
        Some(named)
    }

    /// The Daemon's reply to request `id`. A refused or unsaved submission ends its prompt; one
    /// that ran no turn (a built-in) has nothing to wait for. An accepted Cancel ends the prompts
    /// it stopped.
    pub(super) fn replied(&mut self, id: RequestId, reply: &Reply) {
        if let Some(mut cancel) = self.cancels.remove(&id) {
            match reply {
                Reply::Accepted { .. } | Reply::Failed { .. } => {
                    for prompt in cancel.stopped {
                        self.end(prompt, Answer::Cancelled);
                    }
                }
                Reply::Rejected {
                    reason: Rejection::TurnMoved,
                } if !cancel.later => {
                    cancel.stopped.retain(|id| {
                        self.open
                            .iter()
                            .any(|prompt| prompt.id == *id && prompt.ended.is_none())
                    });
                    if !cancel.stopped.is_empty() {
                        self.retry = Some(cancel);
                    }
                }
                Reply::Rejected { .. } => tracing::info!(?reply, "the daemon refused a cancel"),
            }
            return;
        }
        let ended = match reply {
            Reply::Rejected { reason } => Answer::Failed(reason.to_string()),
            Reply::Failed { message } => Answer::Failed(message.clone()),
            // A User Turn always records `Outcome::UserTurn`; no outcome at all is a built-in the
            // Client opens itself (`/help`, a bare `/`), which runs nothing.
            Reply::Accepted {
                outcome: Some(Outcome::UserTurn),
                ..
            } => return,
            Reply::Accepted { .. } => Answer::Finished,
        };
        self.end(id, ended);
    }

    /// The Daemon refused request `id`.
    pub(super) fn refused(&mut self, id: RequestId, message: String) {
        self.cancels.remove(&id);
        self.end(id, Answer::Failed(message));
    }

    fn end(&mut self, id: RequestId, answer: Answer) {
        if let Some(prompt) = self.open.iter_mut().find(|prompt| prompt.id == id) {
            prompt.ended.get_or_insert(answer);
        }
    }

    /// The Pending Restorations of `root` whose every item is ours and that have not been
    /// returned before, to be acknowledged. One that mixes items stays for the TUI.
    pub(super) fn acknowledgeable(&mut self, root: &Session) -> Vec<TurnId> {
        let ours: Vec<TurnId> = root
            .pending_restorations()
            .iter()
            .filter(|restored| {
                !restored.items.is_empty()
                    && !self.acknowledged.contains(&restored.turn_id)
                    && (0..restored.items.len()).all(|index| {
                        self.ours.contains(&UserKey {
                            turn: restored.turn_id,
                            index,
                        })
                    })
            })
            .map(|restored| restored.turn_id)
            .collect();
        self.acknowledged.extend(&ours);
        ours
    }

    /// Nothing more came for a while: the prompts that wait for the reason of their failure give
    /// up at the next `settle`.
    pub(super) fn quiet(&mut self) {
        self.quiet = true;
    }

    /// Whether a prompt is stopped and waits for the reason, which a later `quiet` ends.
    pub(super) fn awaiting_reason(&self) -> bool {
        self.unexplained
    }

    /// The prompts that have ended, in the order they were sent, given the Session as it is now.
    /// `subagents_unfinished` is asked only of a prompt that is otherwise settled.
    pub(super) fn settle(
        &mut self,
        root: &Session,
        subagents_unfinished: impl FnOnce() -> bool,
    ) -> Vec<(RequestId, Answer)> {
        let unfinished = LazyCell::new(subagents_unfinished);
        let mut answers = Vec::new();
        let mut waiting = Vec::new();
        let mut unexplained = false;
        for prompt in std::mem::take(&mut self.open) {
            match self.verdict(&prompt, root, &unfinished) {
                Verdict::Done(answer) => answers.push((prompt.id, answer)),
                Verdict::Open => waiting.push(prompt),
                Verdict::Unexplained => {
                    unexplained = true;
                    waiting.push(prompt);
                }
            }
        }
        self.open = waiting;
        self.unexplained = unexplained;
        self.quiet = false;
        answers
    }

    /// Ends every prompt open with `reason`, as a thread that failed does.
    pub(super) fn fail_all(&mut self, reason: &str) -> Vec<(RequestId, Answer)> {
        self.open
            .drain(..)
            .map(|prompt| (prompt.id, Answer::Failed(reason.to_owned())))
            .collect()
    }

    fn verdict(
        &self,
        prompt: &Prompt,
        root: &Session,
        unfinished: &LazyCell<bool, impl FnOnce() -> bool>,
    ) -> Verdict {
        if let Some(ended) = &prompt.ended {
            // The updates of the commit that stopped it come before its answer.
            return match ended {
                Answer::Cancelled => self.stopped(true, ""),
                _ => Verdict::Done(ended.clone()),
            };
        }
        // Not this prompt's own failure to wait out: an error ends the turn.
        if let Some(error) = root.live().error()
            && !prompt
                .stale_error
                .as_ref()
                .is_some_and(|stale| Arc::ptr_eq(stale, error))
        {
            return Verdict::Done(Answer::Failed(error.to_string()));
        }
        let Some(first) = prompt.items.first().map(|key| key.turn) else {
            return Verdict::Open;
        };
        match (prompt.fell, user_turn(root, first)) {
            // Taken back: a Cancel restored it, or its files or Skills could not be loaded, which
            // the Agent says right after.
            (Some(false) | None, None) => return self.not_prepared(prompt, root),
            (Some(by_cancel), _) => return self.stopped(by_cancel, CALL_FAILED),
            (None, Some(_)) => {}
        }
        if self.mid_commit || !settled(root, first, &self.undelivered) || **unfinished {
            return Verdict::Open;
        }
        match last_assistant_after(root, first) {
            Some((id, TurnStatus::Interrupted)) => {
                self.stopped(self.cancelled.contains(&id), ENDED_EARLY)
            }
            _ => Verdict::Done(Answer::Finished),
        }
    }

    /// `Cancelled` for a Cancel, once the commit that did it has ended; else a failure, once its
    /// reason has been waited for.
    fn stopped(&self, by_cancel: bool, failure: &str) -> Verdict {
        if by_cancel {
            if self.mid_commit {
                Verdict::Open
            } else {
                Verdict::Done(Answer::Cancelled)
            }
        } else if self.quiet {
            Verdict::Done(Answer::Failed(failure.into()))
        } else {
            Verdict::Unexplained
        }
    }

    /// A turn taken back without a Cancel: the failures the Agent reports for it.
    fn not_prepared(&self, prompt: &Prompt, root: &Session) -> Verdict {
        let submission = root.live().preparation_submission();
        if submission.is_some() && submission != prompt.stale_preparation {
            let failures = root.live().preparation_failures();
            return Verdict::Done(Answer::Failed(wording(failures.iter())));
        }
        self.stopped(false, NOT_PREPARED)
    }
}

/// Whether the root has work a Cancel would stop.
pub(super) fn running(root: &Session) -> bool {
    root.is_executing() || root.has_active_assistant_turn()
}

mod read;
#[cfg(test)]
mod stops;
#[cfg(test)]
mod tests;
