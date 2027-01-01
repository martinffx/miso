//! A retry of the user's text under the same Request ID acts once and gets the same reply: while
//! the message is in flight, after it settled, after Miso restarted, and after a crash that
//! left it sending.

use super::*;

/// Moves the Subagent to a state main's restart finds: it answered, main has its result, and the
/// root is opened again with `setup`.
async fn reopened_with_idle_child(setup: Setup) -> (Rig, Uuid) {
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

#[tokio::test]
async fn a_retry_while_the_message_is_in_flight_acts_once_and_gets_the_same_reply() {
    let (mut rig, child) = reopened_with_idle_child(Setup {
        child_answers: true,
        paused: true,
        ..Setup::default()
    })
    .await;
    let id = Uuid::new_v4();

    // Main's log is held, so the message is still being written when its retry arrives.
    let original = rig.text_as(id, child, "once");
    tokio::time::sleep(SETTLE).await;
    let retry = rig.text_as(id, child, "once");
    tokio::time::sleep(SETTLE).await;
    assert_eq!(rig.recorded().len(), 1);
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Sending
    );
    assert_eq!(
        rig.child_calls.load(Ordering::SeqCst),
        0,
        "nothing sent yet"
    );
    rig.resume_writer();

    let (original, retry) = (reply(original).await, reply(retry).await);
    assert!(is_accepted(&original), "{original:?}");
    assert_eq!(retry, original);
    assert_eq!(rig.recorded().len(), 1);
    let stopped = rig.finish().await;
    let stored = stopped.child(child);
    assert_eq!(
        user_texts(&stored).iter().filter(|t| *t == "once").count(),
        1,
        "the Subagent took it once"
    );
}

#[tokio::test]
async fn a_retry_after_the_message_settled_gets_the_same_reply_and_sends_nothing() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (id, original) = rig.text(child, "once");
    let original = reply(original).await;
    assert!(is_accepted(&original), "{original:?}");

    let retry = reply(rig.text_as(id, child, "once")).await;

    assert_eq!(retry, original);
    assert_eq!(rig.recorded().len(), 1);
    rig.finish().await;
}

#[tokio::test]
async fn a_retry_after_miso_restarted_is_answered_from_the_log_and_sends_nothing() {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (id, original) = rig.text(child, "once");
    let Reply::Accepted { seqs, .. } = reply(original).await else {
        panic!("accepted")
    };
    let mut rig = rig.reopen(Setup::default()).await;

    let retry = reply(rig.text_as(id, child, "once")).await;

    // The log keeps the lines the request wrote, not what the submission became.
    assert_eq!(
        retry,
        Reply::Accepted {
            seqs,
            outcome: None
        }
    );
    assert_eq!(rig.recorded().len(), 1);
    assert_eq!(rig.child_calls.load(Ordering::SeqCst), 0, "no Assignment");
    rig.finish().await;
}

#[tokio::test]
async fn a_retry_after_a_crash_before_the_settle_is_answered_from_the_settled_record_and_sends_nothing()
 {
    let mut rig = Rig::start(Setup::default());
    let child = rig.spawn("general").await;
    let (id, original) = rig.text(child, "once");
    assert!(is_accepted(&reply(original).await));
    let stopped = rig.stop().await;

    // The crash: the commit that settled the message, which carries its Request ID, never landed.
    let path = stopped.store.log_path(stopped.root);
    let text = std::fs::read_to_string(&path).unwrap();
    let carries_id = format!("\"request_id\":\"{id}\"");
    let mut lines: Vec<&str> = text.lines().collect();
    lines.truncate(
        lines
            .iter()
            .position(|line| line.contains(&carries_id))
            .unwrap(),
    );
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let mut rig = stopped.resume(Setup::default());
    // Reopening settled it from the Subagent's log, which holds the message.
    assert_eq!(
        rig.recorded()[0].delivery(),
        &DelegatedMessageStatus::Delivered
    );

    let retry = reply(rig.text_as(id, child, "once")).await;

    assert!(is_accepted(&retry), "{retry:?}");
    assert_eq!(rig.recorded().len(), 1);
    assert_eq!(
        rig.child_calls.load(Ordering::SeqCst),
        0,
        "nothing sent again"
    );
    rig.finish().await;
}

/// The restarted root holds no Session of a Subagent whose result it has, so it names the
/// Subagent by that result.
#[tokio::test]
async fn a_message_after_a_restart_reaches_a_subagent_the_root_only_has_a_result_of() {
    let (mut rig, child) = reopened_with_idle_child(Setup {
        child_answers: true,
        ..Setup::default()
    })
    .await;

    let (id, answer) = rig.text(child, "again");

    let answer = reply(answer).await;
    assert!(is_accepted(&answer), "{answer:?}");
    let recorded = rig.recorded();
    assert_eq!(recorded_ids(&recorded), [id]);
    assert_eq!(recorded[0].subagent(), child);
    assert_eq!(recorded[0].name(), "general");
    let stopped = rig.finish().await;
    assert!(user_texts(&stopped.child(child)).contains(&"again".to_owned()));
}
