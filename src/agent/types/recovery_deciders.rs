//! Deciders for startup recovery: each step decides the Session Events that settle what a crash
//! left open, so recovery is an ordinary commit. Accumulation is in-memory only; the steps that
//! close it say so beside their events.

use super::assistant_deciders::leaving;
use super::decider::Decided;
use super::event::{SessionEvent, SessionField};
use super::user_turn::user_header;
use super::{
    Accumulation, AssistantTurn, AssistantTurnStatus, InterruptCause, RestoredUserTurn, Session,
    ToolItemStatus, UserTurnStatus, end_time_after,
};
use crate::miso_core::tool::ToolResult;

impl Session {
    /// Returns every Submitting user turn to Ready, or to Recorded when it holds a User Shell
    /// Call: its send never completed.
    pub(crate) fn recover_submitting_user_turns(&self) -> Decided<()> {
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

    /// Settles every User Shell Call a crash left Running as Failed ("interrupted by restart")
    /// and records its turn, so `recover_materializing_user_turns` never restores its `!command`
    /// text to the Composer.
    pub(crate) fn recover_running_user_shell_calls(&self) -> Decided<()> {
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
                let interrupted = ToolResult::Failed {
                    code: "interrupted".to_string(),
                    message: "interrupted by restart".to_string(),
                };
                self.settle_user_shell_call(user.id, interrupted).ok()
            })
            .flat_map(|settled| settled.events)
            .collect();
        Decided::new((), events)
    }

    /// Removes every Materializing user turn and records its text for restoration, oldest first.
    /// The value is what was restored.
    pub(crate) fn recover_materializing_user_turns(&self) -> Decided<Vec<RestoredUserTurn>> {
        let restored = self.restorations_of(|user| user.status == UserTurnStatus::Materializing);
        if restored.is_empty() {
            return Decided {
                value: restored,
                events: Vec::new(),
                accumulation: None,
            };
        }
        let mut accumulation: Accumulation = self.intake.accumulation;
        accumulation.close();
        Decided {
            value: restored.clone(),
            events: self.removal_events(&restored),
            accumulation: Some(accumulation),
        }
    }

    /// For a Cancel before the model's first event: removes every Submitting and Ready user turn
    /// and every one still reading files, and records their text for restoration in Session
    /// order. A turn holding a User Shell Call is never restored: a Submitting one goes back to
    /// Recorded, and a running one is left for the stop to settle. The value is what was restored.
    pub(crate) fn restore_unsent_user_turns(&self) -> Decided<Vec<RestoredUserTurn>> {
        let restored = self.restorations_of(|user| {
            user.shell_item().is_none()
                && matches!(
                    user.status,
                    UserTurnStatus::Submitting
                        | UserTurnStatus::Ready
                        | UserTurnStatus::Materializing
                )
        });
        let mut events: Vec<SessionEvent> = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.status == UserTurnStatus::Submitting && user.shell_item().is_some())
            .map(|user| user_header(self, user.with_status(UserTurnStatus::Recorded)))
            .collect();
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

    /// Interrupts every Streaming or AwaitingToolResponse assistant turn, cancelling its open
    /// tools and completing its running reasoning. The value is whether there was one.
    ///
    /// A Streaming turn with no logged tool item is not in the log; its events still upsert it
    /// so the in-memory Session settles it as well.
    pub(crate) fn recover_open_tool_response_turns(&self) -> Decided<bool> {
        let mut events = Vec::new();
        let mut any = false;
        for turn in self.turns.iter().filter_map(|turn| turn.as_assistant()) {
            if !matches!(
                turn.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            ) {
                continue;
            }
            any = true;
            let mut after: AssistantTurn = turn.clone();
            after.settle_open_items();
            after.status = AssistantTurnStatus::Interrupted {
                ended_at: end_time_after(after.started_at),
                cause: InterruptCause::Restart,
            };
            events.extend(leaving(self, turn, after, ()).events);
        }
        Decided {
            value: any,
            events,
            accumulation: None,
        }
    }
}
