//! Whether work that a stop of Miso cuts off may continue, the rules the fold applies, and how
//! a loaded Session recovers that work.

use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::tool::ToolResult;

use super::assistant_deciders::leaving;
use super::decider::Decided;
use super::event::{SessionEvent, SessionField};
use super::user_turn::user_header;
use super::{
    AssistantTurn, AssistantTurnStatus, DelegatedResultTurn, InterruptCause, Item, MessageContent,
    PlanReview, ResultDeliveryState, RunOutcome, Session, ToolItemStatus, ToolKind, Turn,
    TurnHeader, TurnId, TurnStatus, UserTurnStatus, end_time_after,
};

/// The cut-off in a row that ends the work instead of continuing it.
pub const MAX_CUT_OFFS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuation {
    /// Cut-off work continues. `cut_offs` counts the times it was cut off since the last
    /// progress.
    Allowed { cut_offs: u32 },
    /// The user stopped the work, so nothing continues it.
    Stopped,
    /// The work was cut off too many times in a row. It holds and lifts as `Stopped` does.
    GivenUp,
    /// The Mode the work ran in is gone or was never logged. It holds and lifts as `Stopped`
    /// does, but Subagents go on.
    NoMode,
}

impl Default for Continuation {
    fn default() -> Self {
        Self::Allowed { cut_offs: 0 }
    }
}

impl Continuation {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether nothing continues the work until something new lifts this.
    pub fn holds(self) -> bool {
        match self {
            Self::Stopped | Self::GivenUp | Self::NoMode => true,
            Self::Allowed { .. } => false,
        }
    }

    /// Progress restarts the count and leaves a stop.
    pub(super) fn progressed(self) -> Self {
        if self.holds() { self } else { Self::default() }
    }

    /// Ends a stop and leaves a count.
    fn lifted(self) -> Self {
        if self.holds() { Self::default() } else { self }
    }

    /// What upserting `turn` leaves. `is_new` tells a new turn from a replaced one, so that
    /// sending a recovered User Turn again is not progress: a restart loop would never end.
    pub(super) fn after_upsert(self, turn: &TurnHeader, is_new: bool) -> Self {
        match turn {
            TurnHeader::Assistant(header) if header.status() == TurnStatus::Finalized => {
                self.progressed()
            }
            // A new message lifts a stop, and so does one being sent. One queued before the
            // stop is not new, so it stays held until then.
            TurnHeader::User(_) if is_new => Self::default(),
            TurnHeader::User(user) if user.status == UserTurnStatus::Submitting => self.lifted(),
            // A Cancelled result never starts a call, so this does not undo a Cancel.
            TurnHeader::DelegatedResult(result)
                if result.attribution.delivery == ResultDeliveryState::Submitting =>
            {
                self.lifted()
            }
            // A message to a Subagent lifts too, so that its new work continues; the user's
            // stop of one does not.
            TurnHeader::DelegatedMessage(sent)
                if is_new && !matches!(sent.content(), MessageContent::Stop) =>
            {
                self.lifted()
            }
            TurnHeader::Assistant(_)
            | TurnHeader::User(_)
            | TurnHeader::DelegatedResult(_)
            | TurnHeader::DelegatedMessage(_)
            | TurnHeader::Summary(_) => self,
        }
    }
}

impl Session {
    pub fn continuation(&self) -> Continuation {
        self.continuation
    }

    /// Whether the user's stop would end work of this Session, a message to a Subagent included.
    /// The Subagents' own work is the loop's to add.
    pub fn has_work_to_stop(&self) -> bool {
        self.has_own_work_to_stop()
            || self
                .turns
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedMessage(sent) if !sent.is_settled()))
    }

    /// `has_work_to_stop` without those messages: an open Assignment, an open turn, a user message
    /// loading or being sent, a running `!` command or a Delegated Result being sent. A parked
    /// turn counts; a queued User Turn that nothing is sending does not.
    pub fn has_own_work_to_stop(&self) -> bool {
        self.delegation().is_some_and(|run| !run.is_settled())
            || self.has_active_assistant_turn()
            || self.has_submitting_child_results()
            || self
                .turns
                .iter()
                .filter_map(|turn| turn.as_user())
                .any(|user| {
                    matches!(
                        user.status(),
                        UserTurnStatus::Pending
                            | UserTurnStatus::Materializing
                            | UserTurnStatus::Submitting
                    )
                })
    }

    /// The Mode the log holds; `None` when it does not say.
    pub fn logged_mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    /// Records the Mode the Session's work runs in. A root with no turns records none, so that a
    /// change of Mode alone never stores a Session.
    pub fn record_mode(&self, mode: &str) -> Decided<()> {
        let events = if self.logged_mode() == Some(mode) || self.is_root_without_turns() {
            Vec::new()
        } else {
            vec![SessionEvent::SessionSet(SessionField::Mode(mode.into()))]
        };
        Decided::new((), events)
    }

    /// Records that the user stopped the work.
    pub fn record_stop(&self) -> Decided<()> {
        Decided::new((), vec![continuation_set(Continuation::Stopped)])
    }

    /// Lifts a stop, so that later work may continue.
    pub fn lift_stop(&self) -> Decided<()> {
        let lifted = self.continuation.lifted();
        let events = if lifted == self.continuation {
            Vec::new()
        } else {
            vec![continuation_set(lifted)]
        };
        Decided::new((), events)
    }

    /// Whether this recovered Session has work to continue: its own, or, with `open_subagent`, a
    /// Subagent whose Assignment is open and whose result will wake it. It continues in `logged_mode`; idle or
    /// held work needs no Mode.
    pub fn has_work_to_continue(&self, open_subagent: bool) -> bool {
        !self.continuation.holds()
            && (self.has_active_assistant_turn()
                || self.has_queued_message()
                || self.has_submitting_child_results()
                || open_subagent)
    }

    /// The final answer of the Assignment, if it finished its last turn and every message is
    /// answered.
    pub fn assignment_answer(&self) -> Option<String> {
        self.assignment_last_assistant_turn()
            .filter(|turn| turn.status() == TurnStatus::Finalized)
            .filter(|_| !self.has_unanswered_user_turn())
            .map(AssistantTurn::final_answer)
    }

    /// Whether a loop on this Subagent has anything to do. Only a Subagent counts loading
    /// messages: a root's return to the Composer.
    fn has_assignment_work(&self) -> bool {
        self.has_active_assistant_turn()
            || self.has_work_to_send()
            || !self.materializing_user_turn_ids().is_empty()
    }

    /// Whether, between turns, something is still to be sent.
    fn has_work_to_send(&self) -> bool {
        self.has_queued_message()
            || self.is_unanswered_first_assignment()
            || !self.unanswered_sends().is_empty()
            || !self.untaken_commands().is_empty()
    }

    /// How recovery settles this Subagent's open Assignment under `root`; `None` leaves it open,
    /// to be continued.
    pub fn recovered_outcome(&self, root: &Session) -> Option<RunOutcome> {
        let run = self.delegation().filter(|run| !run.is_settled())?;
        if let Some(held) = root.imported_outcome(self.id, run.assignment_number()) {
            return Some(held.clone());
        }
        let cancelled = root.continuation == Continuation::Stopped
            || self.continuation == Continuation::Stopped
            || self
                .assignment_last_assistant_turn()
                .is_some_and(|turn| turn.interrupt_cause() == Some(InterruptCause::UserStop));
        if cancelled {
            Some(RunOutcome::Cancelled {
                incomplete_response: self.partial_response(),
            })
        } else if self.continuation == Continuation::GivenUp || self.logged_mode().is_none() {
            // Without a Mode it could be offered tools it was not to have.
            Some(self.interrupted_outcome())
        } else if self.has_assignment_work() {
            // Reopening an external conversation gives no receipt for the last Assignment.
            (!self.runtime().is_native()).then(|| self.interrupted_outcome())
        } else {
            Some(match self.assignment_answer() {
                Some(response) => RunOutcome::Completed { response },
                None => self.interrupted_outcome(),
            })
        }
    }

    /// The outcome of an Assignment that cannot be continued.
    pub fn interrupted_outcome(&self) -> RunOutcome {
        RunOutcome::Interrupted {
            incomplete_response: self.partial_response(),
        }
    }

    /// What the Assignment's last answer said so far; empty when there is none.
    pub fn partial_response(&self) -> String {
        self.assignment_last_assistant_turn()
            .map(AssistantTurn::response_text)
            .unwrap_or_default()
    }

    /// Settles the open Assignment with `outcome`, ending a turn it left open.
    pub fn end_assignment(&self, outcome: RunOutcome) -> Decided<()> {
        let cause = match outcome {
            RunOutcome::Cancelled { .. } => InterruptCause::UserStop,
            RunOutcome::Completed { .. }
            | RunOutcome::Failed { .. }
            | RunOutcome::Interrupted { .. } => InterruptCause::Restart,
        };
        let mut events = self.interrupt_assistant_turn(cause).events;
        // Refused only when it is settled already, which leaves nothing to add.
        if let Ok(settled) = self.settle_delegation(outcome) {
            events.extend(settled.events);
        }
        Decided::new((), events)
    }

    /// Whether a message waits to be sent, one not yet Ready included.
    fn has_queued_message(&self) -> bool {
        self.turns.iter().any(|turn| is_queued(turn))
    }

    /// Ends recovered work whose Mode cannot be had, so that nothing sends it again. A result on
    /// its way waits again. True when a turn or message of this Session was ended.
    pub fn abandon_cut_off_work(&self) -> Decided<bool> {
        // A queued follow-up of an open turn stays queued, as after a Cancel.
        let open = self.has_active_assistant_turn();
        let unanswered: Vec<&Turn> = self
            .turns
            .iter()
            .map(|turn| &**turn)
            .filter(|turn| turn.as_user().is_some())
            .filter(|turn| is_being_sent(turn) || (!open && is_queued(turn)))
            .collect();
        let mut events = self.revert_child_results().events;
        events.extend(self.end_unanswered(&unanswered, Continuation::NoMode));
        Decided::new(open || !unanswered.is_empty(), events)
    }

    /// Settles what a stop of Miso left open, so that the work can continue, or finishes the
    /// user's stop. A stop of Miso writes nothing, so this reads it off the Session as loaded. An
    /// idle Session yields no events. It goes before any other recovery step: one that returns an
    /// unanswered send first hides the cut-off.
    pub fn recover_cut_off_work(&self) -> Decided<()> {
        let mut events = self.recover_running_user_shell_calls().events;
        let mut sends = self.unanswered_sends();
        if !self.runtime().is_native() {
            // The CLI may have finished even if Miso never saw its first update.
            // Keep the input and partial answer together and wait for fresh input.
            if self.has_active_assistant_turn()
                || !sends.is_empty()
                || self.is_unanswered_first_assignment()
            {
                events.extend(self.end_unanswered(&sends, self.continuation));
            }
            return Decided::new((), events);
        }
        let Continuation::Allowed { cut_offs } = self.continuation else {
            events.extend(self.finished_stop(&sends));
            return Decided::new((), events);
        };
        let open = self.open_assistant_turn();
        let fresh = self.is_unanswered_first_assignment();
        // A parked turn waits for the user, so recovering it again is not another cut-off.
        // A Subagent loads and sends its own message; a root's goes back to the Composer.
        let loading = self.delegation().is_some() && !self.materializing_user_turn_ids().is_empty();
        let continues =
            (open.is_some() && !self.is_parked()) || !sends.is_empty() || fresh || loading;
        let cut_offs = cut_offs.saturating_add(u32::from(continues));
        // Queued as a Ready message is, so sending them is no cut-off. Not part of
        // `unanswered_sends`: a finished stop would read them as accepted.
        sends.extend(self.untaken_commands());
        if continues && cut_offs >= MAX_CUT_OFFS {
            events.extend(self.end_unanswered(&sends, Continuation::GivenUp));
        } else {
            if let Some(turn) = open {
                events.extend(self.continued_turn(turn));
            }
            events.extend(sends.iter().filter_map(|turn| self.to_send_again(turn)));
            let user_ready =
                self.has_ready_user_turn() || sends.iter().any(|turn| turn.as_user().is_some());
            if fresh && !user_ready {
                events.extend(self.readied_commands());
            }
            if continues {
                events.push(continuation_set(Continuation::Allowed { cut_offs }));
            }
        }
        Decided::new((), events)
    }

    /// The events that finish the user's stop. Nothing is to be sent again: what was on its way
    /// is taken back, and what the model accepted is left answered by nothing.
    fn finished_stop(&self, sends: &[&Turn]) -> Vec<SessionEvent> {
        let open = self.has_active_assistant_turn();
        let mut events = self
            .interrupt_assistant_turn(InterruptCause::UserStop)
            .events;
        events.extend(self.revert_child_results().events);
        let sending = self.has_submitting_user_turn() || self.has_submitting_child_results();
        // As a Cancel does, a root hands unsent messages back to the Composer.
        if !open && sending && self.delegation().is_none() {
            events.extend(self.restore_unsent_user_turns().events);
        } else {
            events.extend(self.recover_submitting_user_turns().events);
        }
        let accepted = sends.iter().rev().find(|turn| !is_being_sent(turn));
        if let (false, Some(turn)) = (open, accepted) {
            events.push(empty_answer(Some(turn.id()), InterruptCause::UserStop));
        }
        events
    }

    /// Whether a Delegated Result that starts a call by itself is waiting for one.
    pub fn has_waking_result(&self) -> bool {
        self.turns().iter().any(|turn| match &**turn {
            Turn::DelegatedResult(result) => {
                let attribution = result.attribution();
                attribution.delivery == ResultDeliveryState::Pending
                    && attribution.outcome.delivers_without_prompt()
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
                false
            }
        })
    }

    /// A clean external Main can submit a durable result whose wake was lost.
    pub fn wakes_for_external_result(&self) -> bool {
        self.delegation().is_none()
            && !self.runtime().is_native()
            && !self.continuation().holds()
            && self.awaits_result_wake()
    }

    /// What the turns say of `wakes_for_external_result`: a result waits with no turn open, and
    /// the last one was not cut off.
    pub fn awaits_result_wake(&self) -> bool {
        !self.has_active_assistant_turn()
            && !self.last_turn_interrupted()
            && self.has_waking_result()
    }

    /// Whether a root, or a Subagent in `children`, has work that nothing but loading it would
    /// continue. A parked Session waits for the user, and a held one for a message; a held
    /// root's Subagents go on unless it was stopped.
    pub fn has_work_to_wake<'a>(&self, children: impl IntoIterator<Item = &'a Session>) -> bool {
        self.continuation != Continuation::Stopped
            && (self.has_own_work_to_wake() || self.has_subagent_work_to_wake(children))
    }

    /// `has_work_to_wake` for this Session's own turns, which a Session that was not stopped is
    /// asked.
    pub fn has_own_work_to_wake(&self) -> bool {
        let own = !self.continuation.holds()
            && if self.has_active_assistant_turn() {
                !self.is_parked()
            } else {
                self.has_work_to_send()
            };
        own || self.wakes_for_external_result()
    }

    /// `has_work_to_wake` for the Subagents in `children` of a root that was not stopped. Beside
    /// the root's state it reads only an open turn and the results its turns hold, so with
    /// neither it answers for children whose result the root has not imported.
    pub fn has_subagent_work_to_wake<'a>(
        &self,
        children: impl IntoIterator<Item = &'a Session>,
    ) -> bool {
        // An open turn takes a result itself, a held root keeps it for the next message, and
        // without a logged Mode there is none to answer in.
        let answers = !self.continuation.holds()
            && !self.has_active_assistant_turn()
            && self.logged_mode().is_some();
        children.into_iter().any(|child| {
            let Some(run) = child.delegation() else {
                return false;
            };
            if let Some(outcome) = run.outcome() {
                return answers
                    && outcome.delivers_without_prompt()
                    && self.import_child_result(child).value;
            }
            match child.recovered_outcome(self) {
                None => !child.is_parked(),
                Some(outcome) => {
                    answers
                        && outcome.delivers_without_prompt()
                        && self
                            .imported_outcome(child.id, run.assignment_number())
                            .is_none()
                }
            }
        })
    }

    /// Whether opening this root would set work going: a cut-off or parked turn, its own or a
    /// Subagent's in `children`, or work to wake it for.
    pub fn would_continue<'a>(&self, children: impl IntoIterator<Item = &'a Session>) -> bool {
        let children: Vec<&Session> = children.into_iter().collect();
        (!self.continuation.holds() && self.has_active_assistant_turn())
            || self.has_work_to_wake(children.iter().copied())
            || children.iter().any(|child| {
                child.delegation().is_some_and(|run| !run.is_settled())
                    && child.recovered_outcome(self).is_none()
            })
    }

    /// Whether this is a Subagent whose first Assignment no Assistant Turn has answered. Unlike
    /// `has_fresh_child_assignment`, it may hold turns already, such as a `!` command.
    fn is_unanswered_first_assignment(&self) -> bool {
        self.delegation()
            .is_some_and(|run| !run.is_settled() && run.assignment_number() == 0)
            && self.assistant_turn_count() == 0
    }

    /// Whether every open call of the turn waits for the user.
    pub fn is_parked(&self) -> bool {
        if !self.live().external_permissions().is_empty() {
            return true;
        }
        let Some(turn) = self.awaiting_assistant_turn() else {
            return false;
        };
        let mut open = turn
            .items
            .iter()
            .filter_map(|item| match &**item {
                Item::Tool(tool) if tool.lifecycle.is_open() => Some(tool),
                Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .peekable();
        open.peek().is_some()
            && open.all(|tool| {
                tool.lifecycle.is_asked()
                    || (tool.status() == ToolItemStatus::AwaitingApproval && !tool.is_reviewing())
            })
    }

    /// The User Turns and Delegated Results sent to the model that no Assistant Turn answers, in
    /// Session order. An answer's start is never logged, so they may already be accepted.
    fn unanswered_sends(&self) -> Vec<&Turn> {
        let after_answer = self
            .turns
            .iter()
            .rposition(|turn| turn.as_assistant().is_some())
            .map_or(0, |last| last + 1);
        self.turns
            .iter()
            .enumerate()
            .filter(|(index, turn)| {
                let accepted = match &***turn {
                    Turn::User(user) => user.status == UserTurnStatus::Done,
                    Turn::DelegatedResult(result) => {
                        result.attribution.delivery == ResultDeliveryState::Accepted
                    }
                    Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
                };
                is_being_sent(turn) || (accepted && *index >= after_answer)
            })
            .map(|(_, turn)| &**turn)
            .collect()
    }

    /// The `!` commands that ran to their end after a turn ended at a tool step, so that the
    /// next call would carry them, and that no call has taken.
    fn untaken_commands(&self) -> Vec<&Turn> {
        let steered = self
            .turns
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, turn)| Some((index, turn.as_assistant()?)))
            .filter(|(_, turn)| turn.interrupt_cause() == Some(InterruptCause::Steering));
        let Some((index, _)) = steered else {
            return Vec::new();
        };
        self.turns
            .iter()
            .skip(index + 1)
            .filter(|turn| {
                turn.as_user().is_some_and(|user| {
                    user.status == UserTurnStatus::Recorded
                        && user.shell_item().is_some_and(|tool| {
                            tool.result()
                                .is_some_and(|result| result.status().ran_to_its_end())
                        })
                })
            })
            .map(|turn| &**turn)
            .collect()
    }

    /// The event that readies a cut-off send to go again. A User Turn is queued once more, one
    /// holding a User Shell Call too, or nothing would ask for its answer. A result stays
    /// Submitting: Pending would read as one that only waits for the next call.
    fn to_send_again(&self, turn: &Turn) -> Option<SessionEvent> {
        match turn {
            Turn::User(user) => Some(user_header(self, user.with_status(UserTurnStatus::Ready))),
            Turn::DelegatedResult(result)
                if result.attribution.delivery != ResultDeliveryState::Submitting =>
            {
                Some(self.delivery_set(result, ResultDeliveryState::Submitting))
            }
            Turn::DelegatedResult(_)
            | Turn::Assistant(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
        }
    }

    /// The events that queue the User Shell Call turns, so that a call starts though nothing else
    /// is waiting. A command still running is interrupted first, and none runs again.
    fn readied_commands(&self) -> impl Iterator<Item = SessionEvent> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.shell_item().is_some())
            .map(|user| user_header(self, user.with_status(UserTurnStatus::Ready)))
    }

    fn delivery_set(
        &self,
        result: &DelegatedResultTurn,
        delivery: ResultDeliveryState,
    ) -> SessionEvent {
        let mut result = result.clone();
        result.attribution.delivery = delivery;
        SessionEvent::TurnUpserted {
            after: self.logged_predecessor(Some(result.id)),
            turn: TurnHeader::DelegatedResult(result),
        }
    }

    /// The events that leave a cut-off `turn` awaiting its tools, so that it continues. Empty
    /// when it already waits as it should.
    ///
    /// A plan review is presented when its response ends, so one cut off before that was never
    /// seen. If a message waits, no review opens: the call says so, and the turn ends for the
    /// message as by steering.
    fn continued_turn(&self, turn: &AssistantTurn) -> Vec<SessionEvent> {
        // What ending the turn would make of each open item.
        let mut ended = turn.clone();
        ended.settle_open_items();
        let streaming = turn.is_streaming();
        let unpresented = streaming && self.has_queued_message();
        let mut withheld = false;
        let mut after = turn.clone();
        after.status = AssistantTurnStatus::AwaitingToolResponse;
        for (index, item) in turn.items.iter().enumerate() {
            let tool = match &**item {
                // The answer that was writing it is gone.
                Item::Reasoning(_) => {
                    after.items.set(index, ended.items[index].clone());
                    continue;
                }
                Item::Tool(tool) if unpresented && tool.lifecycle.plan_review().is_some() => {
                    let said = PlanReview::MESSAGES_FIRST.into();
                    let result = ToolResult::from_execution(Ok(said), false);
                    let mut settled = tool.clone();
                    if let Ok(lifecycle) = tool.lifecycle.settled(result) {
                        settled.lifecycle = lifecycle;
                        after.items.set(index, Arc::new(Item::Tool(settled)));
                        withheld = true;
                    }
                    continue;
                }
                Item::Tool(tool) if tool.lifecycle.is_open() && !tool.lifecycle.is_asked() => tool,
                Item::External(_) | Item::Tool(_) | Item::Response(_) => continue,
            };
            let running = tool.status() == ToolItemStatus::Running;
            if running && !tool.kind().reruns() {
                // It may have had an effect, so it is not repeated. A running call can always
                // settle so.
                let mut cut_off = tool.clone();
                if let Ok(lifecycle) = tool.lifecycle.settled(ToolResult::InterruptedByRestart) {
                    cut_off.lifecycle = lifecycle;
                    after.items.set(index, Arc::new(Item::Tool(cut_off)));
                }
            } else if !running && streaming {
                // It may be half of what the cut-off answer meant to ask for.
                after.items.set(index, ended.items[index].clone());
            } else {
                let mut reopened = tool.clone();
                // An open executable call can always go back.
                if let Ok(lifecycle) = tool.lifecycle.reopened() {
                    reopened.lifecycle = lifecycle;
                    after.items.set(index, Arc::new(Item::Tool(reopened)));
                }
            }
        }
        // With calls still open, the turn ends for the message once they settle.
        let open = after
            .items
            .iter()
            .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_open()));
        if withheld && !open {
            after.status = AssistantTurnStatus::Interrupted {
                ended_at: end_time_after(after.started_at),
                cause: InterruptCause::Steering,
            };
        }
        if after == *turn {
            return Vec::new();
        }
        leaving(self, turn, after, ()).events
    }

    /// Ends work that is not to continue and leaves the Session holding `left`. With something
    /// sent or a first Assignment to answer and no answer begun, an empty one records that it is
    /// not to be sent again.
    fn end_unanswered(&self, sends: &[&Turn], left: Continuation) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        let unsettled = sends
            .iter()
            .filter(|turn| is_being_sent(turn) || is_queued(turn));
        for turn in unsettled {
            match turn {
                Turn::User(user) => {
                    events.push(user_header(self, user.with_status(UserTurnStatus::Done)));
                }
                Turn::DelegatedResult(result) => {
                    let state = if self.runtime().is_native() {
                        ResultDeliveryState::Accepted
                    } else {
                        ResultDeliveryState::Interrupted
                    };
                    events.push(self.delivery_set(result, state));
                }
                Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {}
            }
        }
        if self.has_active_assistant_turn() {
            events.extend(
                self.interrupt_assistant_turn(InterruptCause::Restart)
                    .events,
            );
        } else if !sends.is_empty() || self.is_unanswered_first_assignment() {
            let after = sends
                .last()
                .map(|turn| turn.id())
                .or_else(|| self.logged_predecessor(None));
            events.push(empty_answer(after, InterruptCause::Restart));
        }
        events.push(continuation_set(left));
        events
    }
}

impl ToolKind {
    /// Whether a stop of Miso reruns a call it cut off, because running one twice does no harm.
    pub fn reruns(self) -> bool {
        matches!(self, Self::Read | Self::Skill)
    }
}

fn is_being_sent(turn: &Turn) -> bool {
    match turn {
        Turn::User(user) => user.status == UserTurnStatus::Submitting,
        Turn::DelegatedResult(result) => {
            result.attribution.delivery == ResultDeliveryState::Submitting
        }
        Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
    }
}

fn is_queued(turn: &Turn) -> bool {
    turn.as_user()
        .is_some_and(|user| matches!(user.status, UserTurnStatus::Pending | UserTurnStatus::Ready))
}

/// An Assistant Turn that ended before saying anything, which records that what it follows is
/// not to be sent again.
fn empty_answer(after: Option<TurnId>, cause: InterruptCause) -> SessionEvent {
    let started_at = Utc::now();
    let answer = AssistantTurn {
        id: Uuid::new_v4(),
        started_at,
        items: imbl::Vector::new(),
        status: AssistantTurnStatus::Interrupted {
            ended_at: started_at,
            cause,
        },
    };
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(&answer),
        after,
    }
}

fn continuation_set(continuation: Continuation) -> SessionEvent {
    SessionEvent::SessionSet(SessionField::Continuation(continuation))
}
