//! A Provider Pause does not count against a review's timeout.

use super::*;
use tokio::time::Instant;

const WAIT: Duration = Duration::from_secs(300);

fn approval() -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

async fn review_one(provider: FakeProvider) -> Ruling {
    let resolver = FakeResolver::ok(model_id("openai/gpt-6-luna"), provider);
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());
    let (session, _) = reviewing_session(&["cargo test"]);
    reviews.sync_with_permissions(&session, None, &resolver);
    reviews.next().await.2
}

fn timed_out() -> Ruling {
    Ruling::Escalate(ReviewReason::parse("decision model timed out").unwrap())
}

#[tokio::test(start_paused = true)]
async fn a_review_outlasts_a_pause_longer_than_its_timeout() {
    let provider = FakeProvider::with_actions(vec![ProviderAction::Paused {
        wait: WAIT,
        events: approval(),
    }]);

    assert_eq!(review_one(provider).await, Ruling::Approve);
}

#[tokio::test(start_paused = true)]
async fn an_attempt_that_hangs_after_a_pause_times_out() {
    let provider = FakeProvider::with_actions(vec![ProviderAction::Paused {
        wait: WAIT,
        events: Vec::new(),
    }]);
    let started = Instant::now();

    assert_eq!(review_one(provider).await, timed_out());

    // The wall clock moves a little while the tokio clock stands still.
    let expected = WAIT + REVIEW_TIMEOUT;
    let waited = started.elapsed();
    assert!(
        waited > expected - Duration::from_secs(1) && waited < expected + Duration::from_secs(1),
        "waited {waited:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_retry_time_at_either_end_of_the_calendar_does_not_panic() {
    let past = FakeProvider::with_events(vec![
        std::iter::once(paused(chrono::DateTime::<Utc>::MIN_UTC))
            .chain(approval())
            .collect(),
    ]);
    let future = FakeProvider::with_events(vec![
        std::iter::once(paused(chrono::DateTime::<Utc>::MAX_UTC))
            .chain(approval())
            .collect(),
    ]);

    assert_eq!(review_one(past).await, Ruling::Approve);
    assert_eq!(review_one(future).await, Ruling::Approve);
}

#[tokio::test(start_paused = true)]
async fn a_lookup_or_a_stream_that_never_answers_times_out() {
    let lookup = FakeProvider {
        lookup_hangs: true,
        ..FakeProvider::with_events(Vec::new())
    };
    let open = FakeProvider::with_actions(vec![ProviderAction::NeverOpens]);

    assert_eq!(review_one(lookup).await, timed_out());
    assert_eq!(review_one(open).await, timed_out());
}

#[tokio::test]
async fn turning_auto_approval_off_during_a_pause_aborts_and_escalates_the_call() {
    let (waiting_tx, waiting_rx) = oneshot::channel();
    let (drop_tx, drop_rx) = oneshot::channel();
    let provider = FakeProvider::with_actions(vec![ProviderAction::PauseUntilDrop {
        waiting: waiting_tx,
        dropped: drop_tx,
    }]);
    let resolver = FakeResolver::ok(model_id("openai/gpt-6-luna"), provider);
    let mut reviews = Reviews::new(PathBuf::new(), ClientEnv::default());
    let (mut session, ids) = reviewing_session(&["cargo test"]);
    reviews.sync_with_permissions(&session, None, &resolver);
    tokio::time::timeout(TEST_TIMEOUT, waiting_rx)
        .await
        .expect("the review is waiting")
        .expect("waiting");

    // What the Agent loop does when Auto Approval is turned off.
    let reason = ReviewReason::parse("auto approval turned off").unwrap();
    apply_decider(&mut session, |s| s.escalate_review(ids[0], reason)).expect("escalate");
    reviews.sync_with_permissions(&session, None, &resolver);

    assert!(reviews.is_empty());
    tokio::time::timeout(TEST_TIMEOUT, drop_rx)
        .await
        .expect("aborted")
        .expect("dropped");
}
