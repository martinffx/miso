//! A real agent loop with a scripted provider behind a real thread (see `run`): the loop's Feed and
//! the thread's requests go between them one at a time, and what the editor is told is what counts.
//! No prompt may be answered before the loop is idle, and each must be once it is.

use miso_agent::Scenario;
use miso_core::protocol::{Action, Decision};
use miso_core::types::{Item, ItemId, ResultDeliveryState, Session, Turn, TurnStatus};

mod plan;
mod restart;
mod run;

use run::{Ended, Run};

fn assistants(root: &Session) -> usize {
    root.turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::Assistant(_)))
        .count()
}

/// The text of the last Assistant Turn.
fn last_said(root: &Session) -> String {
    let Some(Turn::Assistant(assistant)) = root
        .turns()
        .iter()
        .rev()
        .map(|t| &**t)
        .find(|t| matches!(t, Turn::Assistant(_)))
    else {
        return String::new();
    };
    assistant
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Response(response) => Some(response.text().into_owned()),
            Item::External(_) | Item::Reasoning(_) | Item::Tool(_) => None,
        })
        .collect()
}

fn streaming(root: &Session) -> bool {
    root.turns()
        .iter()
        .any(|turn| matches!(&**turn, Turn::Assistant(a) if a.status() == TurnStatus::Streaming))
}

fn failed_with(run: &Run, text: &str) -> bool {
    run.answers()
        .iter()
        .any(|ended| matches!(ended, Ended::Failed(message) if message.contains(text)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_turn_answers_when_its_reply_is_finalized() {
    let mut run = Run::start(Scenario::Plain).await;
    run.submit("hi").await;

    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Finished]);
    assert_eq!(run.said(), "hello");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_turn_answers_after_the_continuation() {
    let mut run = Run::start(Scenario::Tool).await;
    run.submit("note something").await;

    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Finished]);
    assert_eq!(assistants(run.root()), 1, "the call and its continuation");
    assert_eq!(run.said(), "noted it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_prompt_sent_while_the_first_runs_is_answered_too() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("first").await;
    run.until(streaming).await;
    run.submit("second").await;
    run.until(|root| root.turns().len() >= 2).await;
    run.release();

    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert_eq!(assistants(run.root()), 2, "one reply to each");
    assert_eq!(run.said(), "firstsecond");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_and_the_answer_to_its_result_hold_the_prompt() {
    let mut run = Run::start(Scenario::Subagent).await;
    run.submit("look around in the background").await;

    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Finished]);
    assert_eq!(last_said(run.root()), "the child found nothing");
    assert!(run.said().ends_with("the child found nothing"));
    assert!(run.root().turns().iter().any(|turn| matches!(
        &**turn,
        Turn::DelegatedResult(result)
            if result.attribution().delivery == ResultDeliveryState::Accepted
    )));
}

// ---- a prompt queued behind one that was taken back

/// Two prompts, the second queued behind the first while the loop waits for the first event of its
/// call.
async fn two_prompts_before_the_first_event(scenario: Scenario) -> Run {
    let mut run = Run::start(scenario).await;
    run.submit("first").await;
    run.until(Session::has_submitting_user_turn).await;
    run.submit("second").await;
    run.until(|root| root.has_submitting_user_turn() && root.has_ready_user_turn())
        .await;
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_before_the_first_token_answers_the_prompt_queued_behind_it_too() {
    let mut run = two_prompts_before_the_first_event(Scenario::Stalled).await;

    run.cancel().await;
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Cancelled]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_ends_before_its_first_event_fails_the_prompt_queued_behind_it_too() {
    let mut run = two_prompts_before_the_first_event(Scenario::StalledEmpty).await;
    run.release();

    run.until_answered(2).await;

    let failed = Ended::Failed("the model call failed before it started".into());
    assert_eq!(run.answers(), [failed.clone(), failed]);
}

// ---- a prompt queued behind a turn that is taken up

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_queued_behind_a_turn_waits_for_its_own_reply() {
    let mut run = two_prompts_before_the_first_event(Scenario::Pair).await;
    run.release();

    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert!(
        !run.answered_before_hearing("two"),
        "the second turn goes Done in a line, and its reply starts in a delta after it"
    );
    assert_eq!(run.said(), "onetwo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_and_a_prompt_taken_up_together_are_answered_by_one_reply() {
    let mut run = Run::start(Scenario::SubagentHeld).await;
    run.submit("look around in the background").await;
    run.until(|root| {
        root.turns()
            .iter()
            .any(|turn| matches!(&**turn, Turn::DelegatedResult(_)))
    })
    .await;
    run.submit("and tell me").await;
    run.until(Session::has_ready_user_turn).await;
    run.release();

    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert!(!run.answered_before_hearing("third"));
    assert_eq!(run.said(), "launchedthird");
}

// ---- a decision with a prompt queued

/// A prompt whose call waits for the user, and a second prompt queued behind it: the decision
/// that settles the call also ends the turn, as steering.
async fn a_call_waiting_with_a_prompt_queued() -> (Run, ItemId) {
    let mut run = Run::start(Scenario::Approval).await;
    run.submit("do it").await;
    run.until(|root| !root.awaiting_approvals().is_empty())
        .await;
    let call = run.root().awaiting_approvals()[0].id();
    run.submit("and then this").await;
    run.until(Session::has_ready_user_turn).await;
    (run, call)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denial_by_another_client_with_a_prompt_queued_is_steering_and_not_a_cancel() {
    let (mut run, call) = a_call_waiting_with_a_prompt_queued().await;

    run.another_client(Action::ToolApproval {
        tool_item_id: call,
        decision: Decision::Deny { note: None },
    });
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert_eq!(run.said(), "after the answer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_editors_own_reject_with_a_prompt_queued_is_steering_and_not_a_cancel() {
    let (mut run, _) = a_call_waiting_with_a_prompt_queued().await;

    run.asked().await.select("reject_once");
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert_eq!(run.said(), "after the answer");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_client_sending_the_queued_messages_at_once_is_steering_and_not_a_cancel() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("first").await;
    run.until(streaming).await;
    run.submit("second").await;
    run.until(Session::has_ready_user_turn).await;

    run.another_client(Action::SendQueued);
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
}

// ---- errors that are not a prompt's

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_reply_fails_its_prompt_and_not_the_one_that_runs_next() {
    let mut run = Run::start(Scenario::FailedThenReply).await;
    run.submit("first").await;
    run.until(streaming).await;
    run.submit("second").await;
    run.until(Session::has_ready_user_turn).await;
    run.release();

    run.until_answered(2).await;

    assert!(failed_with(&run, "overloaded"), "{:?}", run.answers());
    assert_eq!(run.answers()[1], Ended::Finished);
    assert_eq!(run.said(), "partialtwo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_the_loop_refuses_mid_turn_does_not_fail_the_running_prompt() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("hi").await;
    run.until(Session::is_in_flight).await;
    run.another_client(Action::SetModel(
        "openrouter/moonshotai/kimi-k3".parse().unwrap(),
    ));
    run.until(|root| root.live().error().is_some()).await;
    run.release();

    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Finished]);
    assert_eq!(run.said(), "first");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_about_a_garbled_call_does_not_fail_the_prompt_whose_reply_goes_on() {
    let mut run = Run::start(Scenario::Noisy).await;
    run.submit("hi").await;

    run.until_answered(1).await;

    assert!(run.root().live().error().is_some(), "the loop reported it");
    assert_eq!(run.answers(), [Ended::Finished]);
    assert_eq!(run.said(), "ab");
}

// ---- stopping

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_before_the_first_token_answers_cancelled_and_takes_the_turn_out_of_the_session() {
    let mut run = Run::start(Scenario::Stalled).await;
    run.submit("hi").await;
    run.until(Session::has_submitting_user_turn).await;

    run.cancel().await;
    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Cancelled]);
    run.until(|root| !root.has_submitting_user_turn()).await;
    assert!(!run.root().has_ready_user_turn());
    assert!(!run.root().has_submitting_user_turn());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_mid_stream_answers_cancelled() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("hi").await;
    run.until(Session::is_in_flight).await;

    run.cancel().await;
    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Cancelled]);
    assert_eq!(last_said(run.root()), "first");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_with_a_queued_prompt_lets_it_run_on() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("first").await;
    run.until(Session::is_in_flight).await;
    run.submit("second").await;
    run.until(|root| root.turns().len() >= 2).await;

    run.cancel().await;
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Finished]);
    assert_eq!(last_said(run.root()), "second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_ends_empty_fails_the_prompt() {
    let mut run = Run::start(Scenario::Empty).await;
    run.submit("hi").await;

    run.until_answered(1).await;

    assert_eq!(
        run.answers(),
        [Ended::Failed(
            "the model call failed before it started".into()
        )]
    );
    assert!(run.root().has_ready_user_turn());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_fails_after_acceptance_fails_the_prompt_with_its_error() {
    let mut run = Run::start(Scenario::Failing).await;
    run.submit("hi").await;

    run.until_answered(1).await;

    assert!(failed_with(&run, "overloaded"), "{:?}", run.answers());
    assert!(run.root().last_turn_interrupted());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_cut_short_fails_the_prompt_and_is_not_a_cancel() {
    let mut run = Run::start(Scenario::Cut).await;
    run.submit("hi").await;

    run.until_answered(1).await;

    assert_eq!(
        run.answers(),
        [Ended::Failed("the model's response ended early".into())]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_leaves_an_interrupted_turn_and_is_not_reported_as_cancelled() {
    let mut run = Run::start(Scenario::Steered).await;
    run.submit("first").await;
    run.until(|root| assistants(root) == 1).await;
    run.submit("steer").await;
    run.until(Session::has_ready_user_turn).await;
    run.release();

    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert!(
        run.root().turns().iter().any(|turn| matches!(
            &**turn,
            Turn::Assistant(a) if a.status() == TurnStatus::Interrupted
        )),
        "the first turn was interrupted by the steering"
    );
    assert_eq!(run.said(), "steered");
}

fn acknowledged(run: &Run) -> bool {
    run.forwarded
        .iter()
        .any(|action| matches!(action, Action::AcknowledgeRestoration { .. }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_cannot_be_loaded_fails_the_prompt_and_its_text_is_acknowledged_with_the_next_turn()
 {
    let mut run = Run::start(Scenario::Plain).await;
    run.submit("read @missing.txt").await;

    run.until_answered(1).await;

    assert!(
        failed_with(&run, "could not load @missing.txt"),
        "{:?}",
        run.answers()
    );
    assert!(
        !acknowledged(&run),
        "acknowledging on a root with no turns deletes its log, which closes the Session"
    );
    run.submit("hi").await;
    run.until_answered(2).await;
    assert_eq!(run.answers()[1], Ended::Finished);
    assert_eq!(run.said(), "hello");
    run.until(|root| root.pending_restorations().is_empty())
        .await;
    assert!(acknowledged(&run), "the text of a composer nobody has");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_cancels_the_prompt_it_stopped_and_not_the_queued_one() {
    let mut run = Run::start(Scenario::Held).await;
    run.submit("first").await;
    run.until(Session::is_in_flight).await;
    run.submit("second").await;
    run.until(|root| root.turns().len() >= 2).await;

    run.cancel_by_another_client();
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Finished]);
}
