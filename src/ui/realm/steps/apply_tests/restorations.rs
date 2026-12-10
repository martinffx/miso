//! The restoration steps: a rejected turn comes back to the Composer only when the Client was told
//! of it, and only once the submission that awaits has settled.

use super::*;
use crate::agent::types::UserMessage;

impl Rig {
    /// The Agent restores a rejected turn `text` to this Client: the turn is in the Session, and
    /// the answer to this Client's Cancel names it (a restoration a Client was not told of stays
    /// hidden). No frame has drained either yet.
    fn restores(&mut self, text: &str) {
        let turn = self.fixture.edit(|session| rejected_turn(session, text));
        assert!(self.agent.borrow_mut().cancel(None));
        self.sent.try_recv().unwrap();
        let id = self.sent.last_request_id().unwrap();
        self.sent.reply_to(
            id,
            accepted(Outcome::Restored {
                turn_ids: vec![turn],
            }),
        );
    }
}

/// Rejects a user turn `text` back to the user, leaving it a Pending Restoration.
fn rejected_turn(session: &mut Session, text: &str) -> crate::agent::types::TurnId {
    let id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.reject_user_turn(id)).unwrap();
    id
}

#[test]
fn restored_turns_land_ahead_of_the_draft_and_are_acknowledged_once() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    rig.composer.borrow_mut().edit("next", 4);

    rig.restores("old");
    rig.observe();

    assert_eq!(rig.draft(), "old\n\nnext");
    let acks = rig
        .sent()
        .into_iter()
        .filter(|command| matches!(command, Action::AcknowledgeRestoration { .. }))
        .count();
    assert_eq!(acks, 1);
    rig.publish(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rig.draft(), "old\n\nnext");
    assert_eq!(rig.sent(), vec![], "no second acknowledgement");
}

#[test]
fn a_settling_publish_clears_the_draft_before_its_restorations_land() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("hello");

    rig.restores("old");
    rig.sent
        .reply_to_submission(id, accepted(Outcome::UserTurn));
    rig.observe();

    assert_eq!(rig.draft(), "old", "settle first, then restore");
    let acks = rig
        .sent()
        .into_iter()
        .filter(|command| matches!(command, Action::AcknowledgeRestoration { .. }))
        .count();
    assert_eq!(acks, 1, "acknowledged in the publish that accepts");
}

#[test]
fn restorations_wait_while_a_submission_awaits_and_land_after_it_settles() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("hello");

    rig.restores("old");
    rig.observe();
    assert_eq!(rig.draft(), "hello", "held while awaiting");
    rig.sent
        .reply_to_submission(id, accepted(Outcome::UserTurn));
    rig.observe();

    assert_eq!(rig.draft(), "old");
}

#[test]
fn a_restoration_held_while_a_submission_awaits_lands_ahead_of_the_draft_when_it_is_rejected() {
    let mut rig = Rig::new();
    rig.publish(|_| {});
    let id = rig.submit("new draft");
    rig.restores("old");
    rig.observe();
    assert_eq!(rig.draft(), "new draft", "held while awaiting");

    rig.sent.reply_to_submission(
        id,
        Reply::Rejected {
            reason: Rejection::NotIdle,
        },
    );
    rig.observe();

    assert_eq!(rig.draft(), "old\n\nnew draft");
}
