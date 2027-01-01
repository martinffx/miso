//! A Plan Review answered in a terminal while an editor's prompt runs: a decision is steering,
//! a Dismiss or a Cancel is not.

use miso_agent::Scenario;
use miso_core::protocol::Action;
use miso_core::types::{ApprovalNote, BuildContext, PlanDecision, Session};
use uuid::Uuid;

use super::run::{Ended, Run};
use super::streaming;

async fn planning(scenario: Scenario) -> Run {
    let mut run = Run::start(scenario).await;
    run.another_client(Action::SetMode("plan".into()));
    run.until(|root| root.live().mode() == "plan").await;
    run.submit("plan this").await;
    run
}

fn review(run: &Run) -> Uuid {
    run.root().plan_review().expect("a review waits").review_id
}

/// The editor's prompt whose plan is under review, and a second one queued behind it.
async fn a_review_with_a_prompt_queued() -> Run {
    let mut run = planning(Scenario::Plan).await;
    run.until(|root| root.plan_review().is_some()).await;
    run.submit("and then this").await;
    run.until(Session::has_ready_user_turn).await;
    run
}

fn decide(run: &mut Run, decision: PlanDecision) {
    let (session_id, review_id) = (run.root().id(), review(run));
    run.another_client(Action::PlanDecision {
        session_id,
        review_id,
        decision,
    });
}

async fn both_finish(mut run: Run) {
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Finished, Ended::Finished]);
    assert_eq!(run.said(), "after the decision");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revise_with_a_prompt_queued_is_steering_and_not_a_cancel() {
    let mut run = a_review_with_a_prompt_queued().await;

    let note = ApprovalNote::parse("smaller").expect("a note");
    decide(&mut run, PlanDecision::Revise(note));

    both_finish(run).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_to_build_here_with_a_prompt_queued_is_steering_and_not_a_cancel() {
    let mut run = a_review_with_a_prompt_queued().await;

    decide(
        &mut run,
        PlanDecision::Approve {
            context: BuildContext::Keep,
            note: None,
        },
    );

    both_finish(run).await;
}

/// The planning Session ends its work as a Dismiss does; what was queued there runs on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_with_a_clean_context_cancels_the_planning_prompt() {
    let mut run = a_review_with_a_prompt_queued().await;

    run.build_fresh(review(&run));
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Finished]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dismissed_review_cancels_the_prompt_and_not_the_queued_one() {
    let mut run = a_review_with_a_prompt_queued().await;

    decide(&mut run, PlanDecision::Dismiss);
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Finished]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_while_a_review_waits_cancels_the_prompt() {
    let mut run = a_review_with_a_prompt_queued().await;

    run.cancel_by_another_client();
    run.until_answered(2).await;

    assert_eq!(run.answers(), [Ended::Cancelled, Ended::Finished]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_editors_stop_while_a_review_waits_cancels_the_prompt() {
    let mut run = planning(Scenario::Plan).await;
    run.until(|root| root.plan_review().is_some()).await;

    run.cancel().await;
    run.until_answered(1).await;

    assert_eq!(run.answers(), [Ended::Cancelled]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_withheld_for_a_queued_message_leaves_both_prompts_to_finish() {
    let mut run = planning(Scenario::PlanHeld).await;
    run.until(streaming).await;
    run.submit("and then this").await;
    run.until(Session::has_ready_user_turn).await;
    run.release();
    run.until(|root| root.plan_review().is_some()).await;
    assert!(run.answers().is_empty(), "{:?}", run.answers());

    decide(
        &mut run,
        PlanDecision::Approve {
            context: BuildContext::Keep,
            note: None,
        },
    );

    both_finish(run).await;
}
