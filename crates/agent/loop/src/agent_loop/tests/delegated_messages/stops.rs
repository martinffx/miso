//! A stop the user sends a Subagent: recorded in main's transcript once, when it reaches a
//! running Subagent, and never as a reason to wake main.

use super::*;

/// A Cancel naming the latest turn of Subagent `child`, once the root's copy of it has that turn.
async fn stop_of(rig: &mut Rig, child: Uuid) -> Action {
    let named = cancel_latest(&rig.follower.child_until(child, |_| true).await);
    tokio::time::sleep(SETTLE).await;
    named
}

#[tokio::test]
async fn a_stop_that_reaches_a_running_subagent_is_recorded_once_and_does_not_wake_main() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let stop = stop_of(&mut rig, child).await;

    let (id, answer) = rig.request(child, stop.clone());
    let answer = reply(answer).await;

    assert!(matches!(answer, Reply::Accepted { .. }), "{answer:?}");
    let recorded = rig.recorded();
    assert_eq!(recorded_ids(&recorded), [id]);
    assert_eq!(recorded[0].content(), &MessageContent::Stop);
    assert_eq!(recorded[0].delivery(), &DelegatedMessageStatus::Delivered);

    // A retry is answered again, and records nothing twice.
    let again = reply(rig.request_as(id, child, stop)).await;
    assert_eq!(again, answer);
    assert_eq!(rig.recorded().len(), 1);

    // The Subagent's cancelled result is recorded without waking main.
    rig.follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rig.main_calls(), 0);
    rig.finish().await;
}

#[tokio::test]
async fn a_retried_stop_queued_behind_the_shutdown_gets_the_subagents_reply_again() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let stop = stop_of(&mut rig, child).await;
    let (id, answer) = rig.request(child, stop.clone());
    let answer = reply(answer).await;
    assert!(matches!(answer, Reply::Accepted { .. }), "{answer:?}");

    // Nothing awaits in between, so the loop finds both queued and stops at the first.
    rig.commands.send_command(Command::Shutdown).unwrap();
    let again = rig.request_as(id, child, stop);

    assert_eq!(reply(again).await, answer);
    rig.open.send_replace(true);
    tokio::time::timeout(WAIT, rig.run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_stop_to_an_idle_subagent_records_nothing() {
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
    let (_, answer) = rig.request(
        child,
        Action::Cancel {
            turn_id: Uuid::nil(),
        },
    );

    assert_eq!(rejected(&reply(answer).await), Some(Rejection::TurnMoved));
    assert!(rig.recorded().is_empty());
    rig.finish().await;
}

#[tokio::test]
async fn a_stop_naming_a_moved_turn_records_nothing() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    rig.follower.child_until(child, |_| true).await;

    let (_, answer) = rig.request(
        child,
        Action::Cancel {
            turn_id: Uuid::new_v4(),
        },
    );

    assert_eq!(rejected(&reply(answer).await), Some(Rejection::TurnMoved));
    assert!(rig.recorded().is_empty());
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 1, "it still runs");
    rig.finish().await;
}

#[tokio::test]
async fn mains_own_ctrl_c_stops_its_subagents_and_records_no_message() {
    let mut rig = Rig::start(Setup::default());
    rig.spawn("general").await;

    let answer = reply(rig.ctrl_c()).await;

    assert!(matches!(answer, Reply::Accepted { .. }), "{answer:?}");
    rig.follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    assert!(rig.recorded().is_empty());
    rig.finish().await;
}

#[tokio::test]
async fn a_stop_with_no_turn_id_reaches_a_subagent_whose_model_has_not_answered() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    tokio::time::timeout(WAIT, async {
        while rig.child_calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the model is called");

    // The UI names no turn when the Subagent has none yet.
    let (_, answer) = rig.request(
        child,
        Action::Cancel {
            turn_id: Uuid::nil(),
        },
    );

    let answer = reply(answer).await;
    assert!(matches!(answer, Reply::Accepted { .. }), "{answer:?}");
    let session = rig
        .follower
        .session_until(|s| {
            s.turns()
                .iter()
                .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
        })
        .await;
    assert!(
        session
            .turns()
            .iter()
            .any(|turn| matches!(&**turn, Turn::DelegatedResult(_))),
        "the Subagent stopped and its result was recorded"
    );
    rig.finish().await;
}
