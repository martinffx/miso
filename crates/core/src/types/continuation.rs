//! Whether work that a stop of Miso cuts off may continue, the rules the fold applies, and how
//! a loaded Session recovers that work.

use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::assistant_deciders::leaving;
use super::decider::Decided;
use super::event::{SessionEvent, SessionField};
use super::user_turn::user_header;
use super::{
    AssistantTurn, AssistantTurnStatus, DelegatedResultTurn, InterruptCause, Item,
    ResultDeliveryState, Session, ToolItemStatus, ToolKind, Turn, TurnHeader, TurnStatus,
    UserTurnStatus,
};

/// The cut-off in a row that ends the work instead of continuing it.
const MAX_CUT_OFFS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuation {
    /// Cut-off work continues. `cut_offs` counts the times it was cut off since the last
    /// progress.
    Allowed { cut_offs: u32 },
    /// The user stopped the work, so nothing continues it.
    Stopped,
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

    /// Progress restarts the count. A stop stays: only sending a message lifts it.
    pub(super) fn progressed(self) -> Self {
        match self {
            Self::Allowed { .. } => Self::default(),
            Self::Stopped => Self::Stopped,
        }
    }

    /// What upserting `turn` leaves. `is_new` tells a new turn from a replaced one, so that
    /// sending a recovered User Turn again is not progress: a restart loop would never end.
    pub(super) fn after_upsert(self, turn: &TurnHeader, is_new: bool) -> Self {
        match turn {
            TurnHeader::Assistant(header) if header.status() == TurnStatus::Finalized => {
                self.progressed()
            }
            TurnHeader::User(user) => {
                let next = if is_new { self.progressed() } else { self };
                // Submitting is the message being sent to the model, which lifts a stop.
                if user.status == UserTurnStatus::Submitting && next == Self::Stopped {
                    Self::default()
                } else {
                    next
                }
            }
            TurnHeader::Assistant(_)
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

    /// Settles what a stop of Miso left open, so that the work can continue, or finishes the
    /// user's stop. A stop of Miso writes nothing, so this reads it off the Session as loaded. An
    /// idle Session yields no events. It goes before any other recovery step: one that returns an
    /// unanswered send first hides the cut-off.
    pub fn recover_cut_off_work(&self) -> Decided<()> {
        let mut events = self.recover_running_user_shell_calls().events;
        let sends = self.unanswered_sends();
        let Continuation::Allowed { cut_offs } = self.continuation else {
            events.extend(
                self.interrupt_assistant_turn(InterruptCause::UserStop)
                    .events,
            );
            // What was answered or recorded stays as it is: nothing is to be sent again.
            events.extend(
                sends
                    .iter()
                    .filter(|turn| is_being_sent(turn))
                    .filter_map(|turn| self.unsent(turn)),
            );
            return Decided::new((), events);
        };
        let open = self.open_assistant_turn();
        // A parked turn waits for the user, so recovering it again is not another cut-off.
        let continues = (open.is_some() && !self.is_parked())
            || sends.iter().any(|turn| is_to_send_again(turn))
            || self.has_fresh_child_assignment();
        let cut_offs = cut_offs.saturating_add(u32::from(continues));
        if continues && cut_offs >= MAX_CUT_OFFS {
            events.extend(self.give_up(&sends));
        } else {
            if let Some(turn) = open {
                events.extend(self.continued_turn(turn));
            }
            events.extend(sends.iter().filter_map(|turn| self.unsent(turn)));
            if continues {
                events.push(continuation_set(Continuation::Allowed { cut_offs }));
            }
        }
        Decided::new((), events)
    }

    /// Whether a root, or a Subagent in `children`, has work that nothing but loading it would
    /// continue. A parked Session waits for the user, and a stopped one for a message.
    pub fn has_work_to_wake<'a>(&self, children: impl IntoIterator<Item = &'a Session>) -> bool {
        if self.continuation == Continuation::Stopped {
            return false;
        }
        let own = if self.has_active_assistant_turn() {
            !self.is_parked()
        } else {
            self.has_ready_user_turn()
                || self.has_fresh_child_assignment()
                || self.has_results_to_resend()
                || self
                    .unanswered_sends()
                    .iter()
                    .any(|turn| is_to_send_again(turn))
        };
        own || children.into_iter().any(|child| {
            child.delegation().is_some_and(|run| !run.is_settled())
                && child.continuation != Continuation::Stopped
                && !child.is_parked()
        })
    }

    /// Whether the waiting Delegated Results are ones whose answer was cut off, which are sent
    /// again, unlike results that wait for the next call. Progress resets the count and an open
    /// turn takes them with its next call, so only a cut-off with nothing answered since leaves
    /// both.
    pub fn has_results_to_resend(&self) -> bool {
        matches!(self.continuation, Continuation::Allowed { cut_offs: 1.. })
            && !self.has_active_assistant_turn()
            && self.unseen_results_start() < self.turns.len()
    }

    /// Whether every open call of the turn waits for the user.
    fn is_parked(&self) -> bool {
        let Some(turn) = self.awaiting_assistant_turn() else {
            return false;
        };
        let mut open = turn
            .items
            .iter()
            .filter_map(|item| match &**item {
                Item::Tool(tool) if tool.lifecycle.is_open() => Some(tool),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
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

    /// The event that takes back a send, so that it goes again.
    fn unsent(&self, turn: &Turn) -> Option<SessionEvent> {
        match turn {
            Turn::User(user) => Some(user_header(self, user.with_status(user.returned_status()))),
            Turn::DelegatedResult(result) => {
                Some(self.delivery_set(result, ResultDeliveryState::Pending))
            }
            Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => None,
        }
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
    fn continued_turn(&self, turn: &AssistantTurn) -> Vec<SessionEvent> {
        // What ending the turn would make of each open item.
        let mut ended = turn.clone();
        ended.settle_open_items();
        let streaming = turn.is_streaming();
        let mut after = turn.clone();
        after.status = AssistantTurnStatus::AwaitingToolResponse;
        for (index, item) in turn.items.iter().enumerate() {
            let tool = match &**item {
                // The answer that was writing it is gone.
                Item::Reasoning(_) => {
                    after.items.set(index, ended.items[index].clone());
                    continue;
                }
                Item::Tool(tool) if tool.lifecycle.is_open() && !tool.lifecycle.is_asked() => tool,
                Item::Tool(_) | Item::Response(_) => continue,
            };
            // A running call that may have had an effect is not repeated, and a call that a cut-off
            // answer had not started may be half of what it meant to ask for.
            let ends = if tool.status() == ToolItemStatus::Running {
                !tool.kind().reruns()
            } else {
                streaming
            };
            if ends {
                after.items.set(index, ended.items[index].clone());
            } else if !tool.lifecycle.is_unprepared() {
                let mut reopened = tool.clone();
                // An open executable call can always go back.
                if let Ok(lifecycle) = tool.lifecycle.reopened() {
                    reopened.lifecycle = lifecycle;
                    after.items.set(index, Arc::new(Item::Tool(reopened)));
                }
            }
        }
        if after == *turn {
            return Vec::new();
        }
        leaving(self, turn, after, ()).events
    }

    /// Ends work that keeps being cut off and stops the Session. With no answer begun, an empty
    /// one records that what was sent is not to be sent again.
    fn give_up(&self, sends: &[&Turn]) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        for turn in sends.iter().filter(|turn| is_being_sent(turn)) {
            match turn {
                Turn::User(user) => {
                    events.push(user_header(self, user.with_status(UserTurnStatus::Done)));
                }
                Turn::DelegatedResult(result) => {
                    events.push(self.delivery_set(result, ResultDeliveryState::Accepted));
                }
                Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {}
            }
        }
        if self.has_active_assistant_turn() {
            events.extend(
                self.interrupt_assistant_turn(InterruptCause::Restart)
                    .events,
            );
        } else {
            let started_at = Utc::now();
            let answer = AssistantTurn {
                id: Uuid::new_v4(),
                started_at,
                items: imbl::Vector::new(),
                status: AssistantTurnStatus::Interrupted {
                    ended_at: started_at,
                    cause: InterruptCause::Restart,
                },
            };
            events.push(SessionEvent::TurnUpserted {
                turn: TurnHeader::from(&answer),
                after: sends.last().map(|turn| turn.id()),
            });
        }
        events.push(continuation_set(Continuation::Stopped));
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

/// Whether an unanswered send starts a call once taken back. A User Shell Call alone does not.
fn is_to_send_again(turn: &Turn) -> bool {
    match turn {
        Turn::User(user) => user.returned_status() == UserTurnStatus::Ready,
        Turn::DelegatedResult(_) => true,
        Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
    }
}

fn continuation_set(continuation: Continuation) -> SessionEvent {
    SessionEvent::SessionSet(SessionField::Continuation(continuation))
}
