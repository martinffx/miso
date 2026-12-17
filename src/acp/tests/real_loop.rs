//! A real agent loop with a scripted provider, its Feed folded step by step into the thread's
//! Replicas and Prompts as the thread does: no prompt may answer before the loop is idle, and each
//! must answer once it is.

use std::collections::VecDeque;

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

    /// Takes the next update as the thread does, and asserts that whatever answers are given are
    /// given with the loop idle.
    async fn step(&mut self) {
        let (id, update) = self.feed.next().await;
        if id == self.replicas.root().id()
            && let Update::Committed { lines } = &update
        {
            self.prompts.lines(lines, self.replicas.root());
        }
        self.replicas.apply(id, update).unwrap();
        for (request, reply) in &mut self.replies {
            if let Ok(reply) = reply.try_recv() {
                self.prompts.replied(*request, &reply);
            }
        }
        let answers = self
            .prompts
            .settle(self.replicas.root(), self.replicas.subagents_unfinished());
        if !answers.is_empty() {
            assert!(
                idle(self.replicas.root()) && !self.replicas.subagents_unfinished(),
                "answered {answers:?} before the loop was idle: {:#?}",
                self.replicas.root().turns()
            );
        }
        self.answered.extend(answers);
    }

    /// Steps until `count` prompts have answered.
    async fn until_answered(&mut self, count: usize) {
        while self.answered.len() < count {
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
