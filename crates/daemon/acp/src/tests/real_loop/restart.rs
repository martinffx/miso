//! A Stop the loop applied whose answer was lost with the connection. It acts once: nothing
//! another Client asks for afterwards is stopped by it.

use miso_agent::Scenario;
use miso_core::protocol::Action;
use miso_core::types::{Session, TurnStatus};
use uuid::Uuid;

use super::run::{Ended, Run};
use super::streaming;

fn asks(run: &mut Run, text: &str) {
    run.another_client(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    });
}

fn cancels(run: &Run) -> usize {
    let cancel = |action: &&Action| matches!(action, Action::Cancel { .. });
    run.forwarded.iter().filter(cancel).count()
}

/// The stop took the message back, so nothing in the Session says that it was applied, and it is
/// sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_before_the_first_token_sent_again_stops_nothing_more() {
    let mut run = Run::start(Scenario::Stalled).await;
    run.submit("first").await;
    run.until(Session::has_submitting_user_turn).await;
    run.cancel().await;
    run.unheard_until(|root| !root.has_submitting_user_turn())
        .await;
    asks(&mut run, "theirs");
    run.unheard_until(|root| super::assistants(root) == 1 && !root.has_active_assistant_turn())
        .await;
    // The script has run out, so this call never answers.
    asks(&mut run, "more");
    run.unheard_until(Session::has_submitting_user_turn).await;

    run.reconnect().await;
    run.until_answered(1).await;
    for _ in 0..20 {
        run.step().await;
    }

    assert_eq!(cancels(&run), 2, "{:?}", run.forwarded);
    assert!(
        run.root().has_submitting_user_turn(),
        "{:#?}",
        run.root().turns()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_the_session_shows_is_not_sent_again() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("first").await;
    run.until(streaming).await;
    run.cancel().await;
    run.unheard_until(|root| {
        root.turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
            .any(|turn| turn.status() == TurnStatus::Interrupted)
    })
    .await;

    run.reconnect().await;
    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Cancelled]);
    assert_eq!(cancels(&run), 1, "{:?}", run.forwarded);
}
