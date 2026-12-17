//! A real agent loop with a scripted provider, its Feed folded step by step into the thread's
//! Replicas and Prompts as the thread does: no prompt may answer before the loop is idle, and each
//! must answer once it is.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::sync::oneshot;
use uuid::Uuid;

use crate::acp::prompt::{Answer, Prompts};
use crate::acp::replicas::Replicas;
use crate::agent::agent_loop::feed_driver::{LoopFeed, Scenario};
use crate::agent::protocol::Reply;
use crate::agent::types::{Item, ResultDeliveryState, Session, Turn, TurnStatus, UserTurnStatus};
use crate::protocol::Update;

struct Run {
    feed: LoopFeed,
    replicas: Replicas,
    prompts: Prompts,
    replies: Vec<(Uuid, oneshot::Receiver<Reply>)>,
    answered: VecDeque<(Uuid, Answer)>,
}

impl Run {
    fn start(scenario: Scenario) -> Self {
        let feed = LoopFeed::start(scenario);
        let replicas = Replicas::new(feed.snapshot());
        Self {
            feed,
            replicas,
            prompts: Prompts::default(),
            replies: Vec::new(),
            answered: VecDeque::new(),
        }
    }

    fn submit(&mut self, text: &str) -> Uuid {
        let (id, reply) = self.feed.submit(text);
        self.prompts.begin(id, self.replicas.root());
        self.replies.push((id, reply));
        id
    }

    /// Cancels as the thread does: naming the latest turn it knows.
    fn cancel(&mut self) {
        let root = self.replicas.root();
        let latest = root.turns().last().map_or(Uuid::nil(), |turn| turn.id());
        let (id, reply) = self.feed.cancel(latest);
        self.prompts.cancelling(id, root);
        self.replies.push((id, reply));
    }

    /// Another Client's Cancel: a request that is none of our prompts, which no reply tells us of.
    fn cancel_by_another_client(&mut self) {
        let root = self.replicas.root();
        let latest = root.turns().last().map_or(Uuid::nil(), |turn| turn.id());
        self.feed.cancel(latest);
    }

    /// Takes the next update as the thread does.
    async fn step(&mut self) {
        let (id, update) = self.feed.next().await;
        let before = self.replicas.root().clone();
        let lines = match &update {
            Update::Committed { lines } if id == before.id() => Some(lines.clone()),
            _ => None,
        };
        self.replicas.apply(id, update).unwrap();
        if let Some(lines) = lines {
            self.prompts
                .committed(&lines, &before, self.replicas.root());
        }
        for (request, reply) in &mut self.replies {
            if let Ok(reply) = reply.try_recv() {
                self.prompts.replied(*request, &reply);
            }
        }
        self.settle();
    }

    /// Settles the prompts, and asserts that a prompt that finished did so with the loop idle.
    fn settle(&mut self) {
        let replicas = &self.replicas;
        let answers = self
            .prompts
            .settle(replicas.root(), || replicas.subagents_unfinished());
        if answers
            .iter()
            .any(|(_, answer)| *answer == Answer::Finished)
        {
            assert!(
                idle(replicas.root()) && !replicas.subagents_unfinished(),
                "answered {answers:?} before the loop was idle: {:#?}",
                replicas.root().turns()
            );
        }
        self.answered.extend(answers);
    }

    /// Steps until `count` prompts have answered. A prompt that waits for the reason of a failure
    /// gives up when the Feed has nothing more, as the thread does.
    async fn until_answered(&mut self, count: usize) {
        while self.answered.len() < count {
            if !self.prompts.awaiting_reason() {
                self.step().await;
            } else if tokio::time::timeout(Duration::from_millis(100), self.step())
                .await
                .is_err()
            {
                self.prompts.quiet();
                self.settle();
            }
        }
    }

    /// Steps until the root satisfies `reached`.
    async fn until(&mut self, reached: impl Fn(&Session) -> bool) {
        while !reached(self.root()) {
            self.step().await;
        }
    }

    fn root(&self) -> &Session {
        self.replicas.root()
    }
}

/// Nothing of the root is still to run.
fn idle(root: &Session) -> bool {
    root.turns().iter().all(|turn| match &**turn {
        Turn::User(user) => matches!(
            user.status(),
            UserTurnStatus::Done | UserTurnStatus::Recorded
        ),
        Turn::Assistant(assistant) => {
            matches!(
                assistant.status(),
                TurnStatus::Finalized | TurnStatus::Interrupted
            )
        }
        Turn::DelegatedResult(result) => {
            result.attribution().delivery == ResultDeliveryState::Accepted
                || !result.attribution().outcome.delivers_without_prompt()
        }
        Turn::Summary(_) => true,
    })
}

/// What the last Assistant Turn said.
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
            Item::Reasoning(_) | Item::Tool(_) => None,
        })
        .collect()
}

fn assistants(root: &Session) -> usize {
    root.turns()
        .iter()
        .filter(|turn| matches!(&***turn, Turn::Assistant(_)))
        .count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_turn_answers_when_its_reply_is_finalized() {
    let mut run = Run::start(Scenario::Plain);
    let id = run.submit("hi");

    run.until_answered(1).await;

    assert_eq!(run.answered, [(id, Answer::Finished)]);
    assert_eq!(last_said(run.root()), "hello");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_turn_answers_after_the_continuation() {
    let mut run = Run::start(Scenario::Tool);
    let id = run.submit("note something");

    run.until_answered(1).await;

    assert_eq!(run.answered, [(id, Answer::Finished)]);
    assert_eq!(assistants(run.root()), 1, "the call and its continuation");
    assert_eq!(last_said(run.root()), "noted it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_prompt_sent_while_the_first_runs_is_answered_too() {
    let mut run = Run::start(Scenario::Held);
    let first = run.submit("first");
    while !run
        .root()
        .turns()
        .iter()
        .any(|turn| matches!(&**turn, Turn::Assistant(a) if a.status() == TurnStatus::Streaming))
    {
        run.step().await;
    }
    let second = run.submit("second");
    run.feed.release();

    run.until_answered(2).await;

    let answered: Vec<_> = run.answered.iter().map(|(id, _)| *id).collect();
    assert_eq!(answered, [first, second]);
    assert!(
        run.answered
            .iter()
            .all(|(_, answer)| *answer == Answer::Finished)
    );
    assert_eq!(assistants(run.root()), 2, "one reply to each");
    assert_eq!(last_said(run.root()), "second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_and_the_answer_to_its_result_hold_the_prompt() {
    let mut run = Run::start(Scenario::Subagent);
    let id = run.submit("look around in the background");

    run.until_answered(1).await;

    assert_eq!(run.answered, [(id, Answer::Finished)]);
    assert_eq!(last_said(run.root()), "the child found nothing");
    assert!(run.root().turns().iter().any(|turn| matches!(
        &**turn,
        Turn::DelegatedResult(result)
            if result.attribution().delivery == ResultDeliveryState::Accepted
    )));
}

// ---- stopping

fn failed_with(run: &Run, text: &str) -> bool {
    run.answered
        .iter()
        .any(|(_, answer)| matches!(answer, Answer::Failed(message) if message.contains(text)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_before_the_first_token_answers_cancelled_and_leaves_the_turn_queued() {
    let mut run = Run::start(Scenario::Stalled);
    let id = run.submit("hi");
    run.until(Session::has_submitting_user_turn).await;

    run.cancel();
    run.until_answered(1).await;

    assert_eq!(run.answered, [(id, Answer::Cancelled)]);
    run.until(|root| !root.has_submitting_user_turn()).await;
    assert!(run.root().has_ready_user_turn());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_mid_stream_answers_cancelled() {
    let mut run = Run::start(Scenario::Held);
    let id = run.submit("hi");
    run.until(Session::is_in_flight).await;

    run.cancel();
    run.until_answered(1).await;

    assert_eq!(run.answered, [(id, Answer::Cancelled)]);
    assert_eq!(last_said(run.root()), "first");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_with_a_queued_prompt_lets_it_run_on() {
    let mut run = Run::start(Scenario::Held);
    let first = run.submit("first");
    run.until(Session::is_in_flight).await;
    let second = run.submit("second");
    run.until(|root| root.turns().len() >= 2).await;

    run.cancel();
    run.until_answered(2).await;

    assert_eq!(
        run.answered,
        [(first, Answer::Cancelled), (second, Answer::Finished)]
    );
    assert_eq!(last_said(run.root()), "second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_ends_empty_fails_the_prompt() {
    let mut run = Run::start(Scenario::Empty);
    let id = run.submit("hi");

    run.until_answered(1).await;

    assert_eq!(
        run.answered,
        [(
            id,
            Answer::Failed("the model call failed before it started".into())
        )]
    );
    assert!(run.root().has_ready_user_turn());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_that_fails_after_acceptance_fails_the_prompt_with_its_error() {
    let mut run = Run::start(Scenario::Failing);
    run.submit("hi");

    run.until_answered(1).await;

    assert!(failed_with(&run, "overloaded"), "{:?}", run.answered);
    assert!(run.root().last_turn_interrupted());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stream_cut_short_fails_the_prompt_and_is_not_a_cancel() {
    let mut run = Run::start(Scenario::Cut);
    let id = run.submit("hi");

    run.until_answered(1).await;

    assert_eq!(
        run.answered,
        [(
            id,
            Answer::Failed("the model's response ended early".into())
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_leaves_an_interrupted_turn_and_is_not_reported_as_cancelled() {
    let mut run = Run::start(Scenario::Steered);
    let first = run.submit("first");
    run.until(|root| assistants(root) == 1).await;
    let second = run.submit("steer");
    run.until(Session::has_ready_user_turn).await;
    run.feed.release();

    run.until_answered(2).await;

    assert_eq!(
        run.answered,
        [(first, Answer::Finished), (second, Answer::Finished)]
    );
    assert!(
        run.root().turns().iter().any(|turn| matches!(
            &**turn,
            Turn::Assistant(a) if a.status() == TurnStatus::Interrupted
        )),
        "the first turn was interrupted by the steering"
    );
    assert_eq!(last_said(run.root()), "steered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_cannot_be_loaded_fails_the_prompt_and_its_text_is_acknowledged() {
    let mut run = Run::start(Scenario::Plain);
    run.submit("read @missing.txt");

    run.until_answered(1).await;

    assert!(
        failed_with(&run, "could not load @missing.txt"),
        "{:?}",
        run.answered
    );
    let restored = run.prompts.acknowledgeable(run.replicas.root());
    assert_eq!(
        restored.len(),
        1,
        "the text restored to a composer nobody has is ours to acknowledge"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_clients_stop_cancels_the_prompt_it_stopped_and_not_the_queued_one() {
    let mut run = Run::start(Scenario::Held);
    let first = run.submit("first");
    run.until(Session::is_in_flight).await;
    let second = run.submit("second");
    run.until(|root| root.turns().len() >= 2).await;

    run.cancel_by_another_client();
    run.until_answered(2).await;

    assert_eq!(
        run.answered,
        [(first, Answer::Cancelled), (second, Answer::Finished)]
    );
}
