//! When a prompt has ended, and how. Pure: events in (the lines the Daemon wrote, replies, the
//! Session as folded), answers out; no IO, and the caller owns the connection.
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
//!   sent after the line. So is a Delegated Result that goes Accepted. When a commit takes
//!   either up while no Assistant Turn is open, the last Assistant Turn is noted, and `settled` is
//!   false until another one is. A commit that takes up both sends the result, the start, then
//!   the User Turn, so the second finds the new turn open and notes nothing.
//! - A child's result is imported, as a line, before its `ChildEnded`; an unfinished Subagent
//!   is one the root has not ended, so the result holds the prompt from there on.
//! - A Subagent may be announced after the `subagent` receipt, but the turn that spawned it stays
//!   open until its continuation finishes, which cannot happen before the announcement.
//!
//! How it ended is read from the last Assistant Turn once the Session has settled, because steering
//! also leaves Interrupted turns: the turn's recorded cause tells a stop from steering. An
//! Interrupted last turn is `cancelled` when the user's stop is its cause (a Cancel by any Client,
//! leaving Plan Mode, a Dismiss), or when the user stopped the Session while it was still the last
//! one, as before a steered reply begins. That stop is noted when its line arrives, because leaving
//! Plan Mode lifts it at once. A stream that fails or ends after
//! it was taken up interrupts the turn with no request behind it, and reports its error, if any, in
//! a later commit: that is a failure, and the error ends the prompts it stopped when it arrives
//! (`errored`); with none, its reason is waited for until `quiet`. The same holds for a User Turn
//! or Delegated Result that falls back from Submitting to the queue: it no longer holds the prompt,
//! nor any prompt whose own turn is Ready, for the loop gave up starting it.
//!
//! A fresh Snapshot (after a lag or a lost Daemon) shows turns whose lines were not seen: a prompt
//! that has claimed no item is matched to the new user item with its text. After a lag the same loop
//! runs, so a turn that went back in it fell back as above. A root that was loaded again
//! (`RootLoop::LoadedAgain`) has recovered: what was sent and not answered is queued to be sent
//! again and an open reply stays open, so neither is a failure. A live error in the Snapshot says
//! the new loop has already failed to send, and a held root (the user's stop, too many cut-offs,
//! or no Mode to go on in) will not send: then what went back counts as above. A prompt also ends
//! there when the new loop will not answer it (`loaded`), for that hold, or because that error left
//! it queued or left a result it waits for unsent.
//!
//! An accepted Cancel's answer waits for the lines it committed, which the Daemon may write after
//! its reply.

use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use self::read::{
    delivery, last_assistant, last_assistant_after, last_assistant_id, last_user_stop, latest_turn,
    settled, stopped_between, taken_up, took_up_between, user_turn, wording,
};

use super::UserKey;
use miso_core::protocol::{AgentError, Outcome, Reply, RequestId, SubmissionId};
use miso_core::session_log::LOG_WRITE_FAILED;
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::event::{Rejection, SessionEvent};
use miso_core::types::{
    Continuation, MAX_CUT_OFFS, ResultDeliveryState, Session, Turn, TurnId, TurnStatus, UserTurn,
    UserTurnStatus,
};

/// How long a stopped prompt waits for the reason the Daemon gives right after: an error is sent
/// in the commit that follows the one that interrupted the turn.
pub const REASON_GRACE: Duration = Duration::from_millis(300);

const CALL_FAILED: &str = "the model call failed before it started";
const ENDED_EARLY: &str = "the model's response ended early";
const NOT_PREPARED: &str = "the message could not be prepared";
const NOT_CONTINUED: &str =
    "the Mode it ran in is not available, so the work a restart cut off was ended";

/// How a prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Finished,
    Cancelled,
    /// It failed, with this message.
    Failed(String),
}

/// Which loop a fresh Snapshot is of, next to the one followed until now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootLoop {
    /// The same one, as after a lag.
    Same,
    /// A new one: the Daemon was restarted, or closed the root and opened it again.
    LoadedAgain,
}

struct PromptCall {
    id: RequestId,
    /// What it submitted, to find its user item in a Snapshot when its lines were missed.
    text: String,
    /// The preparation failures when the prompt was sent, likewise.
    stale_preparation: Option<SubmissionId>,
    /// The user items its lines created, in order.
    items: Vec<UserKey>,
    /// Ended by its reply alone, by a Cancel of ours, or by the error that was its failure.
    ended: Option<Answer>,
    /// Its turn fell back from Submitting to the queue, or was taken back, or a Delegated Result
    /// it waited for did; and what did it.
    fell: Option<Fell>,
}

/// What made a turn fall back or be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fell {
    ByCancel,
    Failed,
}

impl Fell {
    fn of(cancel: bool) -> Self {
        if cancel { Self::ByCancel } else { Self::Failed }
    }
}

/// A Cancel of ours in flight.
struct Cancel {
    /// The turn it names.
    named: TurnId,
    /// The prompts it stops if accepted.
    stopped: Vec<RequestId>,
    /// A prompt was sent after it, which it must not stop.
    later: bool,
    /// The last turn the user's stop had ended when it was sent.
    stop_seen: Option<TurnId>,
}

/// Where one prompt stands.
enum Verdict {
    Done(Answer),
    Open,
    /// Stopped with no Cancel behind it: a failure, whose reason may still come.
    Unexplained,
}

/// The prompts of one Client: those open, and every item they ever sent.
#[derive(Default)]
pub struct PromptCalls {
    open: Vec<PromptCall>,
    /// Every request id this Client sent as a prompt, for lines that arrive after it has ended.
    requests: HashSet<RequestId>,
    ours: HashSet<UserKey>,
    /// The last line seen did not end its commit.
    mid_commit: bool,
    /// The seq of the last root line folded.
    seen: Seq,
    /// The highest seq of the lines an accepted Cancel of ours committed, which may not have
    /// arrived when it was accepted. Nothing while 0.
    due: Seq,
    /// Our Cancels not yet answered.
    cancels: HashMap<RequestId, Cancel>,
    /// A Cancel the Daemon refused because its turn had moved, to be sent again.
    retry: Option<Cancel>,
    /// The Interrupted Assistant Turns that the user's stop ended, or that were the last when it came.
    cancelled: HashSet<TurnId>,
    /// The Delegated Results that went back to Pending without being delivered.
    undelivered: HashSet<TurnId>,
    /// The last Assistant Turn when the loop last took up a turn or a result with none open: its
    /// reply is a later one, and is not here while that is still the last. Nil when there was
    /// none.
    replying: Option<TurnId>,
    /// The Pending Restorations already acknowledged.
    acknowledged: HashSet<TurnId>,
    /// Nothing more came for a while: stop waiting for a reason.
    quiet: bool,
    /// A prompt is stopped and waits for its reason.
    unexplained: bool,
}

impl PromptCalls {
    /// A prompt sent under `id`, before the request leaves, so no line can come first.
    pub(super) fn begin(&mut self, id: RequestId, text: &str, root: &Session) {
        self.requests.insert(id);
        // A Cancel waiting to be sent again must not stop a prompt sent after it.
        self.retry = None;
        for cancel in self.cancels.values_mut() {
            cancel.later = true;
        }
        self.open.push(PromptCall {
            id,
            text: text.to_owned(),
            stale_preparation: root.live().preparation_submission(),
            items: Vec::new(),
            ended: None,
            fell: None,
        });
    }

    pub fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// The user items this Client sent itself, which are never echoed back.
    pub(super) fn ours(&self) -> &HashSet<UserKey> {
        &self.ours
    }

    /// Lines the root wrote, folded from `before` into `after`: the items that the lines of our
    /// requests add to a User Turn are ours, and what the lines of another request did to the
    /// turns of an open prompt is a stop. `Follow` calls this once it has folded the lines.
    pub(crate) fn committed(&mut self, lines: &[LogLine], before: &Session, after: &Session) {
        if let Some(last) = lines.last() {
            self.mid_commit = !last.end;
            self.seen = last.seq;
        }
        self.claim(lines, before);
        let upserted = lines
            .iter()
            .any(|line| matches!(line.event, SessionEvent::TurnUpserted { .. }));
        if upserted && !before.has_active_assistant_turn() && took_up_between(before, after) {
            self.replying = Some(last_assistant_id(before));
        }
        if !self.open.is_empty() {
            self.stops(lines, upserted, true, before, after);
        }
    }

    /// The root was replaced by a Snapshot as of line `seq`, `after`, which is `before` plus lines
    /// that were never seen. A prompt none of whose lines came is matched by its text to the
    /// user items that are new, which then count as ours. `Follow` calls this once it has
    /// reattached the replicas. Returns whether the match spanned more than one possible turn.
    pub(crate) fn snapshotted(
        &mut self,
        before: &Session,
        after: &Session,
        seq: Seq,
        root_loop: RootLoop,
    ) -> bool {
        self.mid_commit = false;
        // The Snapshot holds any reply that has started, so none announced before is still due.
        self.replying = None;
        self.seen = seq;
        let mut new = Vec::new();
        for user in after.turns().iter().filter_map(|turn| turn.as_user()) {
            let held = user_turn(before, user.id()).map_or(0, |held| held.items().len());
            for (index, item) in user.items().iter().enumerate().skip(held) {
                let key = UserKey {
                    turn: user.id(),
                    index,
                };
                if !self.ours.contains(&key) {
                    new.push((key, item.text()));
                }
            }
        }
        let mut ambiguous = false;
        for prompt in self
            .open
            .iter_mut()
            .filter(|prompt| prompt.items.is_empty())
        {
            if let Some(at) = new.iter().position(|(_, text)| *text == prompt.text) {
                let (key, _) = new.remove(at);
                ambiguous |= new
                    .iter()
                    .any(|(other, text)| other.turn != key.turn && *text == prompt.text);
                self.ours.insert(key);
                prompt.items.push(key);
            }
        }
        // A call can have failed and put its turns back while its lines were missed.
        let gave_up = root_loop == RootLoop::Same
            || after.live().error().is_some()
            || after.continuation().holds();
        self.stops(&[], true, gave_up, before, after);
        if root_loop == RootLoop::LoadedAgain {
            self.loaded(after);
        }
        ambiguous
    }

    /// `root` may have been loaded again. With a reply open or a send in progress it goes on, and
    /// takes what waits. Without either, a Pending result waits for the next call, and a held root
    /// or a loop that has already failed to send answers no more: the prompts it leaves unanswered
    /// end here. (Only the connection may have dropped, which reads the same.)
    fn loaded(&mut self, root: &Session) {
        if root.has_active_assistant_turn()
            || root.has_submitting_user_turn()
            || root.has_submitting_child_results()
        {
            return;
        }
        self.undelivered.extend(
            root.turns()
                .iter()
                .map(|turn| turn.id())
                .filter(|id| delivery(root, *id) == Some(ResultDeliveryState::Pending)),
        );
        let continuation = root.continuation();
        let error = root.live().error().map(ToString::to_string);
        if !(continuation.holds() || error.is_some()) {
            return;
        }
        let queued = root.has_ready_user_turn() || root.pending_user_turn_id().is_some();
        let ended = match (continuation, error) {
            (Continuation::Stopped, _) => Answer::Cancelled,
            (_, Some(error)) => Answer::Failed(error),
            (Continuation::GivenUp, None) => Answer::Failed(format!(
                "stopped after {MAX_CUT_OFFS} restarts without progress"
            )),
            (Continuation::NoMode | Continuation::Allowed { .. }, None) => {
                Answer::Failed(NOT_CONTINUED.into())
            }
        };
        for prompt in &mut self.open {
            let Some(first) = prompt.items.first().map(|key| key.turn) else {
                continue;
            };
            let answer = match user_turn(root, first).map(UserTurn::status) {
                // A result it waits for went back, and nothing sends it.
                Some(UserTurnStatus::Done) if prompt.fell.is_some() => ended.clone(),
                Some(UserTurnStatus::Done) if !continuation.holds() => continue,
                Some(UserTurnStatus::Done) => match last_assistant_after(root, first) {
                    Some((_, TurnStatus::Interrupted)) => ended.clone(),
                    // It was answered. A queued turn that is held would keep it from settling.
                    _ if queued => Answer::Finished,
                    _ => continue,
                },
                // Taken back, or still queued, and nothing sends it.
                None if !continuation.holds() => continue,
                None
                | Some(
                    UserTurnStatus::Pending
                    | UserTurnStatus::Materializing
                    | UserTurnStatus::Ready
                    | UserTurnStatus::Recorded
                    | UserTurnStatus::Submitting,
                ) => ended.clone(),
            };
            prompt.ended.get_or_insert(answer);
        }
    }

    /// The Daemon was lost and the Session is now as the Snapshot shows it: a prompt with no item
    /// there is not found, whether or not its reply came, so it ends with `reason`. Nothing is
    /// sent again.
    pub fn unreached(&mut self, reason: &str) {
        for prompt in &mut self.open {
            if prompt.items.is_empty() {
                prompt
                    .ended
                    .get_or_insert(Answer::Failed(reason.to_owned()));
            }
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
    /// another Client). Without one, a turn that falls back or is taken back was failed. A turn that
    /// went back to the queue counts only if the loop that put it there `gave_up`.
    fn stops(
        &mut self,
        lines: &[LogLine],
        upserted: bool,
        gave_up: bool,
        before: &Session,
        after: &Session,
    ) {
        let cancel = lines.iter().any(|line| {
            line.request_id
                .is_some_and(|id| !self.requests.contains(&id))
        });
        // The stop may come after steering ended the turn, and be lifted again right after.
        if after.continuation() == Continuation::Stopped
            && let Some((turn, TurnStatus::Interrupted)) = last_assistant(after)
        {
            self.cancelled.insert(turn);
        }
        if let Some(turn) = stopped_between(before, after) {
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
        let mut back = false;
        for prompt in &mut self.open {
            let Some(first) = prompt.items.first() else {
                continue;
            };
            let was = user_turn(before, first.turn).map(UserTurn::status);
            let now = user_turn(after, first.turn).map(UserTurn::status);
            let went_back = matches!(
                (was, now),
                (
                    Some(UserTurnStatus::Submitting),
                    Some(UserTurnStatus::Pending | UserTurnStatus::Ready)
                )
            );
            let taken_back = matches!(
                (was, now),
                (
                    Some(
                        UserTurnStatus::Pending
                            | UserTurnStatus::Ready
                            | UserTurnStatus::Submitting
                            | UserTurnStatus::Materializing
                    ),
                    None
                )
            );
            if taken_back || (went_back && gave_up) {
                prompt.fell = Some(Fell::of(cancel));
            }
        }
        if gave_up {
            back |= reverted(before, after);
            if upserted {
                back |= self.results_fell_back(cancel, before, after);
            }
        }
        if back {
            // Whichever turn or result went back, the loop gave up its start latch, and nothing
            // starts a turn that is already Ready. A turn still loading resyncs it at its end.
            for prompt in &mut self.open {
                let ready = prompt
                    .items
                    .first()
                    .and_then(|key| user_turn(after, key.turn))
                    .is_some_and(|turn| turn.status() == UserTurnStatus::Ready);
                if ready {
                    prompt.fell.get_or_insert(Fell::of(cancel));
                }
            }
        }
    }

    /// Results being sent or accepted in `before` and back to Pending in `after` (accepted only if
    /// their reply was lost in a load) no longer hold the prompts that were waiting for their
    /// answer. Whether there were any.
    fn results_fell_back(&mut self, cancel: bool, before: &Session, after: &Session) -> bool {
        let mut fell = false;
        for turn in before.turns().iter().rev() {
            let Turn::DelegatedResult(result) = &**turn else {
                continue;
            };
            if !matches!(
                result.attribution().delivery,
                ResultDeliveryState::Submitting | ResultDeliveryState::Accepted
            ) || delivery(after, turn.id()) != Some(ResultDeliveryState::Pending)
            {
                continue;
            }
            fell = true;
            self.undelivered.insert(turn.id());
            for prompt in &mut self.open {
                let first = prompt
                    .items
                    .first()
                    .and_then(|key| user_turn(after, key.turn));
                if first.is_some_and(|first| first.status() == UserTurnStatus::Done) {
                    prompt.fell.get_or_insert(Fell::of(cancel));
                }
            }
        }
        fell
    }

    /// The open prompts whose turn the loop has taken up, and not those still queued behind.
    fn taken_up<'a>(&'a self, root: &'a Session) -> impl Iterator<Item = &'a PromptCall> {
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

    /// Whether the loop is working on a prompt of this Client.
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
                stop_seen: last_user_stop(root),
            },
        );
        named
    }

    /// Sends the Cancel again as `id`, if the Daemon refused the last because its turn had moved
    /// and a prompt it was to stop is still open. It waits, kept, until the latest turn is not the
    /// one refused, so the refusal may come before the lines that moved the turn; it then names
    /// that turn, and so it ends. It never stops a prompt sent after the first. Returns the turn
    /// to name.
    pub(super) fn retry(&mut self, id: RequestId, root: &Session) -> Option<TurnId> {
        let named = latest_turn(root);
        if self.retry.as_ref()?.named == named {
            return None;
        }
        let mut cancel = self.retry.take()?;
        cancel.stopped.retain(|id| {
            self.open
                .iter()
                .any(|prompt| prompt.id == *id && prompt.ended.is_none())
        });
        if cancel.stopped.is_empty() {
            return None;
        }
        cancel.named = named;
        self.cancels.insert(id, cancel);
        Some(named)
    }

    /// The connection was lost: our Cancels it never answered, each to be sent again under its
    /// own id, so that a Daemon that acted on it only says so again, and naming the turn returned.
    /// That is the turn it named, unless `root` no longer has it, as when its reply was never
    /// written: then the latest, unless a prompt was sent after the Cancel. A Daemon that stopped
    /// before it noted the id leaves the stop in the Session, and then it is not sent again.
    pub(super) fn resend_cancels(&mut self, root: &Session) -> Vec<(RequestId, TurnId)> {
        let stopped = last_user_stop(root);
        let mut resent = Vec::new();
        for (id, mut cancel) in std::mem::take(&mut self.cancels) {
            if stopped.is_some() && stopped != cancel.stop_seen {
                for prompt in cancel.stopped {
                    self.end(prompt, Answer::Cancelled);
                }
                continue;
            }
            let gone = !cancel.named.is_nil()
                && !root.turns().iter().any(|turn| turn.id() == cancel.named);
            if gone && !cancel.later {
                cancel.named = latest_turn(root);
            }
            resent.push((id, cancel.named));
            self.cancels.insert(id, cancel);
        }
        resent
    }

    /// The Daemon's reply to request `id`. A refused or unsaved submission ends its prompt; one
    /// that ran no turn (a built-in) has nothing to wait for. An accepted Cancel ends the prompts
    /// it stopped.
    pub fn replied(&mut self, id: RequestId, reply: &Reply) {
        if let Some(mut cancel) = self.cancels.remove(&id) {
            match reply {
                Reply::Accepted { .. } | Reply::Failed { .. } => {
                    if let Reply::Accepted { seqs, .. } = reply {
                        self.due = self.due.max(*seqs.end());
                    }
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
    pub fn refused(&mut self, id: RequestId, message: String) {
        self.cancels.remove(&id);
        self.end(id, Answer::Failed(message));
    }

    fn end(&mut self, id: RequestId, answer: Answer) {
        if let Some(prompt) = self.open.iter_mut().find(|prompt| prompt.id == id) {
            prompt.ended.get_or_insert(answer);
        }
    }

    /// The Pending Restorations of `root` whose every item is ours and that have not been
    /// returned before, to be acknowledged. One that mixes items stays for the TUI. None while
    /// the root has no turns: acknowledging the last restoration of such a root deletes its log,
    /// which closes the Session for every Client; the next turn lets it go.
    pub(super) fn acknowledgeable(&mut self, root: &Session) -> Vec<TurnId> {
        if root.turns().is_empty() {
            return Vec::new();
        }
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

    /// The root reported a new live error `error`. It is the failure of the prompts that were
    /// stopped without a Cancel: their turn was taken back, fell back to the queue, or was
    /// interrupted. A prompt that runs on or is queued behind them is not told of it, and neither
    /// is one whose turn goes on after a refusal. A log that could not be written ends every
    /// prompt, because it sends no more lines. `Follow` calls this once it has folded the error.
    pub(crate) fn errored(&mut self, error: &AgentError, root: &Session) {
        let broken = matches!(error, AgentError::Other(text) if text == LOG_WRITE_FAILED);
        let message = error.to_string();
        let failed: Vec<bool> = self
            .open
            .iter()
            .map(|prompt| broken || self.failed_without_cancel(prompt, root))
            .collect();
        for (prompt, failed) in self.open.iter_mut().zip(failed) {
            if failed {
                prompt.ended.get_or_insert(Answer::Failed(message.clone()));
            }
        }
    }

    /// Whether `prompt` was stopped, and not by a Cancel.
    fn failed_without_cancel(&self, prompt: &PromptCall, root: &Session) -> bool {
        if prompt.fell == Some(Fell::Failed) {
            return true;
        }
        let Some(first) = prompt.items.first().map(|key| key.turn) else {
            return false;
        };
        match user_turn(root, first) {
            None => prompt.fell.is_none(),
            Some(turn) if turn.status() == UserTurnStatus::Done => matches!(
                last_assistant_after(root, first),
                Some((id, TurnStatus::Interrupted)) if !self.cancelled.contains(&id)
            ),
            Some(_) => false,
        }
    }

    /// Nothing more came for a while: the prompts that wait for the reason of their failure give
    /// up at the next `settle`.
    pub fn quiet(&mut self) {
        self.quiet = true;
    }

    /// Whether a prompt is stopped and waits for the reason, which a later `quiet` ends.
    pub fn awaiting_reason(&self) -> bool {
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

    /// Ends every prompt open with `reason`, as when the Client can no longer follow the Session.
    pub fn fail_all(&mut self, reason: &str) -> Vec<(RequestId, Answer)> {
        self.open
            .drain(..)
            .map(|prompt| (prompt.id, Answer::Failed(reason.to_owned())))
            .collect()
    }

    fn verdict(
        &self,
        prompt: &PromptCall,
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
        let Some(first) = prompt.items.first().map(|key| key.turn) else {
            return Verdict::Open;
        };
        match (prompt.fell, user_turn(root, first)) {
            // Taken back: a Cancel restored it (the request behind the commit says so), or its
            // files or Skills could not be loaded, which the Agent says right after.
            (Some(Fell::Failed) | None, None) => return self.not_prepared(prompt, root),
            (Some(fell), _) => return self.stopped(fell == Fell::ByCancel, CALL_FAILED),
            (None, Some(_)) => {}
        }
        if self.mid_commit || !settled(root, &self.undelivered, self.replying) || **unfinished {
            return Verdict::Open;
        }
        match last_assistant_after(root, first) {
            // A Cancel if the user's stop interrupted it, or came while it was still the last
            // Assistant Turn (see `stops`).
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
            if self.mid_commit || self.seen < self.due {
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
    fn not_prepared(&self, prompt: &PromptCall, root: &Session) -> Verdict {
        let submission = root.live().preparation_submission();
        if submission.is_some() && submission != prompt.stale_preparation {
            let failures = root.live().preparation_failures();
            return Verdict::Done(Answer::Failed(wording(failures.iter())));
        }
        self.stopped(false, NOT_PREPARED)
    }
}

/// Whether a User Turn that was Submitting in `before` went back in `after`: to the queue, or to
/// Recorded for an Approved Plan or a User Shell Call.
fn reverted(before: &Session, after: &Session) -> bool {
    before.submitting_user_turn_ids().into_iter().any(|id| {
        matches!(
            user_turn(after, id).map(UserTurn::status),
            Some(UserTurnStatus::Pending | UserTurnStatus::Ready | UserTurnStatus::Recorded)
        )
    })
}

/// Whether the root has work a Cancel would stop. What a stop of the Daemon cut off counts: the
/// next one shows it before it goes on with it.
pub fn running(root: &Session) -> bool {
    root.is_executing() || root.has_active_assistant_turn() || root.has_work_to_continue(false)
}

/// Whether the root has any turn left to run or result being sent, or a Cancel would stop
/// something.
pub(super) fn busy(root: &Session) -> bool {
    // A waiting result is not work: the next prompt's own call takes it.
    let waiting: HashSet<TurnId> = root
        .turns()
        .iter()
        .filter(|turn| {
            matches!(&***turn, Turn::DelegatedResult(result)
                if result.attribution().delivery == ResultDeliveryState::Pending)
        })
        .map(|turn| turn.id())
        .collect();
    running(root) || !settled(root, &waiting, None)
}

mod read;
#[cfg(test)]
mod stops;
#[cfg(test)]
mod tests;
