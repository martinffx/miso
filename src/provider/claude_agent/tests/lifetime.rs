//! How long a Claude Process lives: a review beside it, a cancel, the end of its Session, idle time.

use super::*;
use serde_json::Value;

/// A reply that has begun and goes quiet.
fn begun() -> Vec<Value> {
    let mut lines = says("half");
    lines.truncate(3);
    lines
}

/// Moves the clock on by `time` without waiting it out. The clock is paused only here: a start
/// with a paused clock would time out before the child ran.
async fn pass(time: Duration) {
    // The timer a call leaves behind starts when it first runs.
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_cancel_mid_reply_kills_the_process_and_the_next_message_replays() {
    let mut chat = Chat::new();
    chat.claude.reply(begun());
    chat.user("hello");
    let mut stream = chat.stream().await;
    let first = tokio::time::timeout(Duration::from_secs(10), stream.next()).await;
    assert_eq!(
        first.unwrap(),
        Some(ProviderEvent::TextDelta("half".into()))
    );
    drop(stream);
    chat.claude.starts()[0].gone().await;

    chat.assistant("half");
    chat.exchange("more", "sure").await;
    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("<miso_history>"));
    assert!(starts[1].only_text().ends_with("more"));
}

#[tokio::test]
async fn ending_a_session_closes_a_process_waiting_on_tools() {
    let mut chat = Chat::new();
    chat.ask_to_read().await;
    chat.provider.end_session(chat.scope.session_id);
    chat.claude.starts()[0].gone().await;

    chat.read("toolu_1", "one");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));
    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("<tool_result>"));
    chat.provider.end_session(chat.scope.session_id);
    starts[1].gone().await;
}

#[test]
fn ending_a_session_after_the_runtime_is_gone_does_not_panic() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let first = runtime();
    let mut chat = Chat::new();
    first.block_on(chat.exchange("hello", "hi"));
    drop(first);
    chat.provider.end_session(chat.scope.session_id);
    runtime().block_on(chat.claude.starts()[0].gone());
}

#[tokio::test]
async fn an_idle_process_is_closed_after_five_minutes_and_the_next_message_replays() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    pass(IDLE_CLOSE).await;
    chat.claude.starts()[0].gone().await;

    chat.exchange("more", "sure").await;
    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("hello"));
    chat.provider.end_session(chat.scope.session_id);
    starts[1].gone().await;
}

#[tokio::test]
async fn an_old_timer_does_not_close_a_newer_process() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    pass(IDLE_CLOSE - Duration::from_secs(1)).await;
    chat.exchange("more", "sure").await;
    // The first call's timer is due now; the second call's is not.
    pass(Duration::from_secs(2)).await;
    chat.exchange("again", "yes").await;

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(start.given, [text("hello"), text("more"), text("again")]);
    chat.provider.end_session(chat.scope.session_id);
    start.gone().await;
}

#[tokio::test]
async fn a_process_waiting_on_tools_is_never_closed_by_time() {
    let mut chat = Chat::new();
    chat.ask_to_read().await;
    pass(IDLE_CLOSE * 10).await;
    chat.read("toolu_1", "one");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let [start] = chat.claude.starts().try_into().ok().unwrap();
    assert_eq!(start.given, [text("look"), answer("toolu_1", "one")]);
    chat.provider.end_session(chat.scope.session_id);
    start.gone().await;
}

#[tokio::test]
async fn a_review_leaves_the_waiting_process_of_its_session_alone() {
    let mut chat = Chat::new();
    chat.ask_to_read().await;

    let waiting = std::mem::take(&mut chat.turns);
    chat.scope.purpose = CallPurpose::Review;
    for _ in 0..2 {
        chat.claude.reply(says("approve"));
        chat.turns.clear();
        chat.user("judge this");
        assert_eq!(chat.call().await, said("approve"));
    }

    chat.scope.purpose = CallPurpose::Conversation;
    chat.turns = waiting;
    chat.read("toolu_1", "one");
    chat.claude.reply(says("seen"));
    assert_eq!(chat.call().await, said("seen"));

    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 3, "each review has a process of its own");
    assert_eq!(starts[0].given, [text("look"), answer("toolu_1", "one")]);
    // Nothing keeps a review's process once its call is over.
    starts[1].gone().await;
    starts[2].gone().await;
}

#[tokio::test]
async fn a_process_whose_reply_was_an_error_is_not_kept() {
    let mut chat = Chat::new();
    chat.exchange("hello", "hi").await;
    chat.user("more");
    chat.claude.reply(vec![
        json!({"type": "result", "is_error": true, "result": "limit"}),
    ]);
    let events = chat.call().await;
    assert!(
        matches!(
            &events[..],
            [ProviderEvent::Error(ProviderError::Api { .. })]
        ),
        "{events:?}"
    );
    chat.claude.starts()[0].gone().await;

    chat.exchange("again", "yes").await;
    let starts = chat.claude.starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[1].only_text().contains("<miso_history>"));
}

#[tokio::test]
async fn a_call_cancelled_during_start_up_leaves_no_process() {
    let mut chat = Chat::new();
    chat.scope.env = chat.claude.env(&[("FAKE_STALL", "1")]);
    chat.user("hello");
    let mut stream = chat.stream().await;
    let asked = async {
        while !matches!(&chat.claude.starts()[..], [start] if start.handshake.is_object()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        event = stream.next() => panic!("the handshake ended: {event:?}"),
        () = asked => {}
    }
    drop(stream);
    chat.claude.starts()[0].gone().await;
}

#[tokio::test]
async fn an_ended_session_keeps_no_process() {
    let mut chat = Chat::new();
    chat.provider.end_session(Uuid::new_v4());
    chat.exchange("hello", "hi").await;
    chat.provider.end_session(chat.scope.session_id);
    chat.claude.starts()[0].gone().await;
    chat.exchange("more", "sure").await;
    assert_eq!(chat.start_count(), 2);
}

#[tokio::test]
async fn a_late_stream_leaves_no_process_behind_for_an_ended_session() {
    let mut chat = Chat::new();
    chat.claude.reply(says("hi"));
    chat.user("hello");
    let late = chat.stream().await;
    chat.provider.end_session(chat.scope.session_id);
    assert_eq!(drain(late).await, said("hi"));
    chat.claude.starts()[0].gone().await;
    chat.assistant("hi");
    chat.exchange("more", "sure").await;
    assert_eq!(chat.start_count(), 2);
}
