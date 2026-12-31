//! Deciders for startup recovery: each step decides the Session Events that settle what a crash
//! left open, so recovery is an ordinary commit. Accumulation is in-memory only; the steps that
//! close it say so beside their events.

use super::decider::Decided;
use super::event::{SessionEvent, SessionField};
use super::user_turn::user_header;
use super::{Accumulation, RestoredUserTurn, Session, ToolItemStatus, UserTurnStatus};
use crate::tool::ToolResult;

impl Session {
    /// Returns every Submitting user turn to Ready, or to Recorded when it is never restored:
    /// its send never completed.
    pub fn recover_submitting_user_turns(&self) -> Decided<()> {
        let events = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.status == UserTurnStatus::Submitting)
            .map(|user| user_header(self, user.with_status(user.returned_status())))
            .collect();
        let mut accumulation = self.intake.accumulation;
        accumulation.close();
        Decided {
            value: (),
            events,
            accumulation: Some(accumulation),
        }
    }

    /// Settles every User Shell Call a crash left Running as Interrupted, as a Cancel does,
    /// and records its turn, so `recover_materializing_user_turns` never restores its `!command`
    /// text to the Composer.
    pub fn recover_running_user_shell_calls(&self) -> Decided<()> {
        let events = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.status == UserTurnStatus::Materializing)
            .filter(|user| {
                user.shell_item()
                    .is_some_and(|tool| tool.status() == ToolItemStatus::Running)
            })
            .filter_map(|user| {
                let interrupted = ToolResult::Interrupted { output: None };
                self.settle_user_shell_call(user.id, interrupted).ok()
            })
            .flat_map(|settled| settled.events)
            .collect();
        Decided::new((), events)
    }

    /// Removes every Materializing user turn and records its text for restoration, oldest first.
    /// One that is never restored is recorded instead. The value is what was restored.
    pub fn recover_materializing_user_turns(&self) -> Decided<Vec<RestoredUserTurn>> {
        let materializing = |user: &super::UserTurn| user.status == UserTurnStatus::Materializing;
        let restored =
            self.restorations_of(|user| materializing(user) && !user.is_never_restored());
        let mut events = self.records_of(materializing);
        if !restored.is_empty() {
            events.extend(self.removal_events(&restored));
        }
        let accumulation = (!events.is_empty()).then(|| {
            let mut accumulation: Accumulation = self.intake.accumulation;
            accumulation.close();
            accumulation
        });
        Decided {
            value: restored,
            events,
            accumulation,
        }
    }

    /// For a Cancel before the model's first event: removes every Submitting and Ready user turn
    /// and every one still reading files, and records their text for restoration in Session
    /// order. A turn that is never restored is recorded instead, and a running User Shell Call is
    /// left for the stop to settle. The value is what was restored.
    pub fn restore_unsent_user_turns(&self) -> Decided<Vec<RestoredUserTurn>> {
        let unsent = |user: &super::UserTurn| {
            matches!(
                user.status,
                UserTurnStatus::Submitting | UserTurnStatus::Ready | UserTurnStatus::Materializing
            )
        };
        let restored = self.restorations_of(|user| unsent(user) && !user.is_never_restored());
        let mut events = self.records_of(unsent);
        if !restored.is_empty() {
            events.extend(self.removal_events(&restored));
        }
        // Folding `TurnRemoved` closes accumulation on a removed turn.
        Decided {
            value: restored,
            events,
            accumulation: None,
        }
    }

    /// Records every never-restored user turn `picks` accepts, except one whose User Shell Call
    /// is still running.
    fn records_of(&self, picks: impl Fn(&super::UserTurn) -> bool) -> Vec<SessionEvent> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| picks(user) && user.is_never_restored())
            .filter(|user| {
                user.shell_item()
                    .is_none_or(|tool| tool.status() != ToolItemStatus::Running)
            })
            .map(|user| user_header(self, user.with_status(UserTurnStatus::Recorded)))
            .collect()
    }

    /// The text of every user turn `picks` accepts, oldest first.
    fn restorations_of(&self, picks: impl Fn(&super::UserTurn) -> bool) -> Vec<RestoredUserTurn> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| picks(user))
            .map(|user| RestoredUserTurn {
                turn_id: user.id,
                items: user
                    .items
                    .iter()
                    .map(|item| item.text().to_owned())
                    .collect(),
            })
            .collect()
    }

    /// Removes `restored` and queues them behind the restorations already pending.
    fn removal_events(&self, restored: &[RestoredUserTurn]) -> Vec<SessionEvent> {
        let mut restorations = self.intake.pending_restorations.clone();
        restorations.extend(restored.iter().cloned());
        let mut events: Vec<SessionEvent> = restored
            .iter()
            .map(|turn| SessionEvent::TurnRemoved {
                turn_id: turn.turn_id,
            })
            .collect();
        events.push(SessionEvent::SessionSet(SessionField::Restorations(
            restorations,
        )));
        events
    }
}
