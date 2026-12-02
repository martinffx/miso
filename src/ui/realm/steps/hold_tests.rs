//! The shown turn through the steps: how the interrupted hold and published errors resolve as
//! the Agent publishes turns. Asserted through the shown turn, never private fields.

use super::apply_tests::{Rig, batch};
use super::*;
use crate::agent::protocol::AgentError;
use crate::agent::types::{AssistantTurn, Turn, TurnStatus, UserTurn, UserTurnStatus};
use crate::ui::realm::interrupt::{InterruptSource, Interrupter};
use crate::ui::store::turn::{SessionTurnMemo, TurnSummary, shown_turn};

fn user_turn(status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        chrono::Utc::now(),
        &["steer"],
        status,
    ))
}

fn assistant(status: TurnStatus) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, chrono::Utc::now(), vec![]))
}

impl Rig {
    /// The Agent publishes these turns in place of the Session's.
    fn publish_turns(&mut self, turns: Vec<Turn>) {
        self.publish(|session| {
            let mut slot = session.turns_mut_for_test();
            slot.clear();
            for turn in turns {
                slot.push(turn);
            }
        });
    }

    /// A Ctrl-C on work, through the real Interrupter.
    fn interrupt(&mut self) {
        Interrupter::for_test(&self.agent, &self.ui).press(InterruptSource::CtrlC, false);
    }

    fn shown(&self) -> TurnSummary {
        let state = self.ui.borrow().select(|state| state.turn.clone());
        shown_turn(
            &self.agent.borrow(),
            &state,
            &mut SessionTurnMemo::default(),
        )
        .summary
    }
}

#[test]
fn a_steering_turn_coalesced_with_the_cancel_shows_work_once_the_cancelled_turn_settles() {
    let mut rig = Rig::new();
    rig.publish_turns(vec![
        assistant(TurnStatus::Streaming),
        user_turn(UserTurnStatus::Ready),
    ]);
    rig.interrupt();
    assert_eq!(rig.shown(), TurnSummary::Interrupted);

    rig.publish_turns(vec![
        assistant(TurnStatus::Interrupted),
        user_turn(UserTurnStatus::Submitting),
    ]);

    assert_eq!(rig.shown(), TurnSummary::Streaming);
}

#[test]
fn the_hold_follows_the_open_assistant_turn_not_the_turn_index() {
    let mut rig = Rig::new();
    let earlier = || {
        [
            user_turn(UserTurnStatus::Done),
            assistant(TurnStatus::Finalized),
            user_turn(UserTurnStatus::Done),
        ]
    };
    rig.publish_turns([earlier().to_vec(), vec![assistant(TurnStatus::Streaming)]].concat());
    rig.interrupt();
    assert_eq!(rig.shown(), TurnSummary::Interrupted);

    // The cancelled stream still drains: the turn is open, so the hold stays.
    rig.publish_turns([earlier().to_vec(), vec![assistant(TurnStatus::Streaming)]].concat());
    assert_eq!(rig.shown(), TurnSummary::Interrupted);

    rig.publish_turns(
        [
            earlier().to_vec(),
            vec![
                assistant(TurnStatus::Interrupted),
                user_turn(UserTurnStatus::Submitting),
            ],
        ]
        .concat(),
    );
    assert_eq!(rig.shown(), TurnSummary::Streaming);
}

#[test]
fn a_steering_reply_already_streaming_after_the_cancel_shows_work() {
    let mut rig = Rig::new();
    rig.publish_turns(vec![assistant(TurnStatus::Streaming)]);
    rig.interrupt();

    rig.publish_turns(vec![
        assistant(TurnStatus::Interrupted),
        assistant(TurnStatus::Streaming),
    ]);

    assert_eq!(rig.shown(), TurnSummary::Streaming);
}

#[test]
fn a_stale_view_of_the_cancel_still_releases_for_the_steering_turn() {
    let mut rig = Rig::new();
    rig.publish_turns(vec![
        user_turn(UserTurnStatus::Submitting),
        user_turn(UserTurnStatus::Ready),
    ]);
    rig.interrupt();
    assert_eq!(rig.shown(), TurnSummary::Interrupted);

    rig.publish_turns(vec![
        user_turn(UserTurnStatus::Done),
        assistant(TurnStatus::Interrupted),
        user_turn(UserTurnStatus::Submitting),
    ]);

    assert_eq!(rig.shown(), TurnSummary::Streaming);
}

#[test]
fn a_session_that_reports_the_interruption_releases_the_override_for_later_work() {
    let mut rig = Rig::new();
    rig.publish_turns(vec![assistant(TurnStatus::Streaming)]);
    rig.interrupt();

    rig.publish_turns(vec![assistant(TurnStatus::Interrupted)]);
    assert_eq!(rig.shown(), TurnSummary::Interrupted);

    // A later streaming turn is genuine work again.
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(assistant(TurnStatus::Streaming))
    });
    assert_eq!(rig.shown(), TurnSummary::Streaming);
}

#[test]
fn a_published_error_or_failure_notice_survives_a_publish_that_appends_a_turn() {
    let append = |rig: &mut Rig| {
        rig.publish(|session| {
            session
                .turns_mut_for_test()
                .push(assistant(TurnStatus::Finalized))
        })
    };
    let boom = TurnSummary::Error("boom".into());

    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .live_mut()
            .set_error(AgentError::Other("boom".into()))
    });
    assert_eq!(rig.shown(), boom);
    append(&mut rig);
    assert_eq!(rig.shown(), boom);

    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@missing"))
    });
    let notice = TurnSummary::Error("@missing: file not found".into());
    assert_eq!(rig.shown(), notice);
    append(&mut rig);
    assert_eq!(rig.shown(), notice);
}

#[test]
fn a_live_error_wins_over_a_preparation_failure_from_the_same_publish_or_from_a_child() {
    let boom = TurnSummary::Error("boom".into());

    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .live_mut()
            .set_error(AgentError::Other("boom".into()));
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@missing"));
    });
    assert_eq!(rig.shown(), boom);
    rig.publish(|session| {
        session
            .turns_mut_for_test()
            .push(assistant(TurnStatus::Finalized))
    });
    assert_eq!(rig.shown(), boom);

    let mut rig = Rig::new();
    rig.publish(|session| {
        session
            .live_mut()
            .set_error(AgentError::Other("boom".into()))
    });
    rig.publish(|session| {
        let mut child = Session::default();
        child
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), batch("@child"));
        session.live_mut().put_child(child);
    });
    assert_eq!(rig.shown(), boom);
}
