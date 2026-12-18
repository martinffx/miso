//! A user's message in flight when main stops its Subagents, replaces its Session, exits or
//! switches provider: no Subagent starts because of it afterwards, and the Client is answered.

use super::*;
use crate::agent::subagents::StopStatus;
use crate::agent::subagents::delivery::Delivery;

/// A root reopened with `setup`, whose only Subagent is idle with its result in main's log.
async fn with_an_idle_child(setup: Setup) -> (Rig, Uuid) {
    let mut rig = Rig::start(Setup {
        child_answers: true,
        ..Setup::default()
    });
    let child = rig.spawn("general").await;
    rig.follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    (rig.reopen(setup).await, child)
}

fn held_back() -> Setup {
    Setup {
        child_answers: true,
        paused: true,
        ..Setup::default()
    }
}

/// What a message that never reached its Subagent leaves: not delivered, for the reason.
fn not_delivered(rig: &mut Rig, reason: &Rejection) {
    let recorded = rig.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: reason.to_string()
        }
    );
}

#[tokio::test]
async fn ctrl_c_while_a_message_is_still_being_written_opens_no_assignment() {
    let (mut rig, child) = with_an_idle_child(held_back()).await;

    // Main's log is held, so the message is still being written when Ctrl-C arrives.
    let (id, message) = rig.text(child, "later");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Sending
    );
    let stopped = rig.ctrl_c();
    tokio::time::sleep(SETTLE).await;
    rig.resume_writer();

    let message = reply(message).await;
    assert_eq!(rejected(&message), Some(Rejection::ChildNotWaiting));
    assert!(matches!(reply(stopped).await, Reply::Accepted { .. }));
    not_delivered(&mut rig, &Rejection::ChildNotWaiting);
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 0, "no Assignment");
    let stopped = rig.finish().await;
    assert_eq!(
        stopped.child_lines(child, id),
        0,
        "the Subagent took nothing"
    );
}

#[tokio::test]
async fn after_ctrl_c_a_later_message_to_an_idle_subagent_still_starts_it() {
    let (mut rig, child) = with_an_idle_child(Setup {
        child_answers: true,
        ..Setup::default()
    })
    .await;
    reply(rig.ctrl_c()).await;

    let (_, answer) = rig.text(child, "later");

    assert!(is_accepted(&reply(answer).await));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );
    rig.finish().await;
}

#[tokio::test]
async fn clear_while_a_message_is_still_being_written_opens_no_assignment() {
    let (mut rig, child) = with_an_idle_child(held_back()).await;
    let old = rig.root;

    let (id, message) = rig.text(child, "later");
    tokio::time::sleep(SETTLE).await;
    let (_, cleared) = rig.request(
        rig.root,
        Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        },
    );
    tokio::time::sleep(SETTLE).await;
    rig.resume_writer();

    assert_eq!(
        rejected(&reply(message).await),
        Some(Rejection::ChildNotWaiting)
    );
    assert!(matches!(reply(cleared).await, Reply::Accepted { .. }));
    assert_ne!(rig.follower.session().id(), old, "a new Session");
    // The old Session's log holds the message as it ended: not delivered.
    let stored = rig.store.read(old).unwrap().session;
    let held = stored
        .delegated_message(id)
        .expect("the old Session records it");
    assert_eq!(
        held.delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: Rejection::ChildNotWaiting.to_string()
        }
    );
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 0, "no Assignment");
    rig.finish().await;
}

#[tokio::test]
async fn exit_while_a_message_is_still_being_written_answers_the_client() {
    let (rig, child) = with_an_idle_child(held_back()).await;

    let (id, message) = rig.text(child, "later");
    tokio::time::sleep(SETTLE).await;
    let stopped = rig.stop_after(SETTLE).await;

    assert_eq!(
        rejected(&reply(message).await),
        Some(Rejection::ChildNotWaiting)
    );
    let held = stopped
        .root_session()
        .delegated_message(id)
        .cloned()
        .unwrap();
    assert_eq!(
        held.delivery(),
        &DelegatedMessageStatus::NotDelivered {
            reason: Rejection::ChildNotWaiting.to_string()
        }
    );
    assert_eq!(
        stopped.child_lines(child, id),
        0,
        "the Subagent took nothing"
    );
}

#[tokio::test]
async fn a_message_nobody_reports_is_refused_when_the_drain_ends() {
    // The coordinator's answers never reach main's loop: Ctrl-C answers the Client itself.
    let (mut rig, child) = with_an_idle_child(Setup {
        child_answers: true,
        lose_settlements: true,
        ..Setup::default()
    })
    .await;
    let (_, message) = rig.text(child, "later");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Sending
    );

    rig.ctrl_c();

    let reason = Rejection::DeliveryFailed("the Subagent could not be reached".into());
    assert_eq!(rejected(&reply(message).await), Some(reason.clone()));
    not_delivered(&mut rig, &reason);
    rig.finish().await;
}

fn other_provider() -> Action {
    Action::SetModel("openrouter/moonshotai/kimi-k3".parse().unwrap())
}

#[tokio::test]
async fn a_message_in_flight_during_a_provider_switch_is_answered_once_it_ends() {
    let mut rig = Rig::start(Setup {
        switch: true,
        ..Setup::default()
    });
    let child = rig.spawn("general").await;
    let (_, switching) = rig.request(rig.root, other_provider());
    tokio::time::sleep(SETTLE).await;

    // Main's loop is waiting for the new provider's credentials.
    let (_, message) = rig.text(child, "meanwhile");
    tokio::time::sleep(SETTLE).await;
    rig.resolve_switch();

    assert!(is_accepted(&reply(message).await));
    assert!(matches!(reply(switching).await, Reply::Accepted { .. }));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_message_in_flight_when_a_provider_switch_is_abandoned_is_answered() {
    let mut rig = Rig::start(Setup {
        switch: true,
        ..Setup::default()
    });
    let child = rig.spawn("general").await;
    let (_, switching) = rig.request(rig.root, other_provider());
    tokio::time::sleep(SETTLE).await;
    let (_, message) = rig.text(child, "meanwhile");
    tokio::time::sleep(SETTLE).await;

    // Ctrl-C ends the switch, and with it the Subagents' work.
    let stopped = rig.ctrl_c();

    let answer = reply(message).await;
    assert!(
        is_accepted(&answer) || rejected(&answer).is_some(),
        "{answer:?}"
    );
    reply(stopped).await;
    reply(switching).await;
    assert!(rig.recorded()[0].is_settled());
    rig.finish().await;
}

#[tokio::test]
async fn a_handed_back_message_refused_by_a_drain_leaves_its_first_recorded_state() {
    use crate::agent::protocol::{Message, Sender};
    let mut rig = Rig::start(Setup {
        hold_finished: true,
        ..Setup::default()
    });
    let child = rig.spawn("general").await;
    let (id, answer) = rig.text(child, "later");
    assert!(is_accepted(&reply(answer).await));
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );

    // The Subagent stops without reading the same message again, so the coordinator holds it as
    // one handed back, until main confirms the result: and Ctrl-C comes first.
    let handed_back = Message {
        id,
        text: "later".into(),
        from: Sender::User { skill: None },
    };
    let handle = rig.handle();
    let (stopped, delivery) =
        tokio::join!(handle.stop(child), deliver(&handle, child, handed_back));
    assert_eq!(stopped.unwrap(), StopStatus::Cancelling);
    assert_eq!(delivery, Delivery::Steered);
    tokio::time::timeout(WAIT, rig.ended.notified())
        .await
        .expect("the Subagent is ending");
    assert!(matches!(reply(rig.ctrl_c()).await, Reply::Accepted { .. }));
    rig.release();
    tokio::time::sleep(SETTLE).await;

    let recorded = rig.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].delivery(), &DelegatedMessageStatus::Delivered);
    rig.finish().await;
}
