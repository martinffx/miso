//! Messages held for a Subagent's next Assignment: who is answered, which are dropped, and the
//! order they reach the Subagent in.

use super::restarting::{idle, restarting, rig_holding_the_restart};
use super::*;

/// A blank message is refused at once, so its answer proves the coordinator took every request
/// sent before it.
async fn after_earlier_requests(rig: &Rig, id: Uuid) {
    tokio::task::yield_now().await;
    assert_eq!(
        deliver(&rig.handle, id, message(" ")).await,
        Delivery::Refused(Rejection::Blank)
    );
}

#[tokio::test]
async fn a_cancelled_calls_held_message_opens_no_assignment_and_its_retry_is_delivered_once() {
    let mut rig = rig(4, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let held = message("MSG-RETRY");

    // A call waits for its held message, and ends before the Subagent can take it.
    let waiting = tokio::spawn({
        let (handle, held) = (rig.handle.clone(), held.clone());
        async move { handle.deliver_waiting(id, held).await }
    });
    after_earlier_requests(&rig, id).await;
    waiting.abort();
    let _ = waiting.await;
    rig.handle.confirm(id, Confirmation::Imported);

    let status = rig.handle.stop(id).await.unwrap();
    assert!(
        matches!(status, StopStatus::Idle(_)),
        "the cancelled call's message opened an Assignment: {status:?}"
    );
    let retried = rig.handle.deliver_waiting(id, held).await;
    let ended = rig.finished().await;

    assert_eq!(retried, Ok(Received::Started));
    assert_eq!(ended.delegation().unwrap().assignment_number(), 1);
    assert_eq!(rig.calls_made(), 2);
    assert_eq!(rig.prompt(1).matches("MSG-RETRY").count(), 1);
}

#[tokio::test]
async fn a_users_and_a_tools_held_message_each_get_their_own_answer_once() {
    let mut rig = rig(4, vec![says("first"), says("second")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let (user, tool) = (message("MSG-USER"), message("MSG-TOOL"));

    assert_eq!(deliver(&rig.handle, id, user.clone()).await, Delivery::Held);
    let call = tokio::spawn({
        let (handle, tool) = (rig.handle.clone(), tool.clone());
        async move { handle.deliver_waiting(id, tool).await }
    });
    after_earlier_requests(&rig, id).await;
    rig.handle.confirm(id, Confirmation::Imported);

    let called = tokio::time::timeout(WAIT, call).await.unwrap().unwrap();
    assert_eq!(called, Ok(Received::Started));
    // The user's message is settled once, and the tool's never by event.
    let mut reported = Vec::new();
    rig.event(|event| match event {
        ChildEvent::MessageSettled {
            message_id,
            outcome,
            ..
        } => {
            reported.push((message_id, outcome));
            None
        }
        ChildEvent::Finished { .. } => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(reported, [(user.id, Ok(()))]);
    assert_eq!(rig.calls_made(), 2, "one call answers both");
    for text in ["MSG-USER", "MSG-TOOL"] {
        assert_eq!(rig.prompt(1).matches(text).count(), 1, "{text}");
    }
}

#[tokio::test]
async fn a_cancelled_calls_message_held_beside_a_users_is_dropped_while_the_restart_opens() {
    let (mut rig, mut entered, hold) = rig_holding_the_restart(vec![says("a"), says("b")]);
    let id = rig.spawn().await;
    rig.finished().await;
    let (user, tool) = (message("MSG-USER"), message("MSG-TOOL"));

    assert_eq!(deliver(&rig.handle, id, user.clone()).await, Delivery::Held);
    let call = tokio::spawn({
        let (handle, tool) = (rig.handle.clone(), tool.clone());
        async move { handle.deliver_waiting(id, tool).await }
    });
    after_earlier_requests(&rig, id).await;
    rig.handle.confirm(id, Confirmation::Imported);
    tokio::time::timeout(WAIT, entered.recv()).await.unwrap();
    // The call ends while the restart waits for its provider.
    call.abort();
    let _ = call.await;
    hold.send(()).unwrap();

    assert_eq!(rig.settled(&user).await, Ok(()));
    rig.finished().await;
    let prompt = rig.prompt(1);
    assert_eq!(prompt.matches("MSG-USER").count(), 1, "{prompt}");
    assert!(!prompt.contains("MSG-TOOL"), "{prompt}");
}

/// Waits until Subagent `id`'s log holds the outcome of Assignment `number`.
async fn until_settled(rig: &Rig, id: Uuid, number: u32) {
    let parent = rig.owner.delegating_session_id;
    tokio::time::timeout(WAIT, async {
        while !rig.store.read_child(parent, id).is_ok_and(|record| {
            record
                .session
                .delegation()
                .is_some_and(|run| run.assignment_number() == number && run.is_settled())
        }) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Assignment settles")
}

#[tokio::test]
async fn held_before_the_loop_stopped_reading_then_handed_back_then_later_ones() {
    let (second, _open) = says_after_silence("second");
    let (mut rig, mut entered, hold) =
        rig_holding_the_restart(vec![says("first"), second, says("third")]);
    let id = idle(&mut rig).await;
    let starting = restarting(&rig, id, message("MSG-ONE"), &mut entered).await;
    let (before, handed, after) = (
        message("MSG-BEFORE"),
        message("MSG-HANDED"),
        message("MSG-AFTER"),
    );

    // Held while the restart has not opened its Assignment: nothing reads the loop's queue yet.
    assert_eq!(deliver(&rig.handle, id, before).await, Delivery::Held);
    hold.send(()).unwrap();
    assert_eq!(starting.await.unwrap(), Delivery::Started);
    rig.call_started().await;
    rig.call_started().await;
    // The stop and the message reach the loop one after the other: it stops on the first and
    // never reads the second, which is handed back.
    let (stopped, delivery) = tokio::join!(
        rig.handle.stop(id),
        deliver(&rig.handle, id, handed.clone())
    );
    assert_eq!(stopped.unwrap(), StopStatus::Cancelling);
    assert_eq!(delivery, Delivery::Steered);
    // The loop saves the stop before it stops reading, and settles only after.
    until_settled(&rig, id, 1).await;
    assert_eq!(deliver(&rig.handle, id, after).await, Delivery::Held);
    rig.finished().await;
    rig.handle.confirm(id, Confirmation::Imported);
    let ended = rig.finished().await;

    assert_eq!(response(&ended), "third");
    let prompt = rig.prompt(2);
    let at = |text: &str| {
        assert_eq!(prompt.matches(text).count(), 1, "{text}: {prompt}");
        prompt.find(text).unwrap()
    };
    assert!(at("MSG-BEFORE") < at("MSG-HANDED") && at("MSG-HANDED") < at("MSG-AFTER"));
}
