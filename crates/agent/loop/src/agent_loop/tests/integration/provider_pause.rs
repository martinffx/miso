//! A call held back by a Provider Pause: the wait is published, and a Cancel ends it.
use crate::agent_loop::harness::follower::Follower;
use crate::agent_loop::harness::turns::{inert_child, submit};
use crate::agent_loop::harness::{HoldTool, LoopHarness, RootOptions, seed};
use miso_core::config::ToolLimits;
use miso_core::projection::{PromptProjection, PromptTurn};
use miso_core::protocol::Action;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{ProviderEvent, ProviderPause, RefusalReason, StopReason};
use miso_core::session_log::SessionUpdate;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, InterruptCause,
    LiveChange, ResultDeliveryState, RunOutcome, Session, Turn, UserTurnStatus,
};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

type Stream = mpsc::UnboundedSender<ProviderEvent>;
type Calls = mpsc::UnboundedReceiver<(PromptProjection, Stream)>;

/// Hands the test each call's prompt and the sender that drives its stream.
struct HandDriven(mpsc::UnboundedSender<(PromptProjection, Stream)>);
impl Provider for HandDriven {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (stream, events) = mpsc::unbounded_channel();
        self.0.send((prompt.clone(), stream)).unwrap();
        Box::pin(futures::stream::unfold(events, |mut events| async move {
            events.recv().await.map(|event| (event, events))
        }))
    }
}

fn wait() -> ProviderPause {
    ProviderPause {
        reason: RefusalReason::RateLimited,
        retry_at: chrono::DateTime::from_timestamp(2_000_000_000, 0).unwrap(),
    }
}

struct Main {
    harness: LoopHarness,
    calls: Calls,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl Main {
    fn root() -> Self {
        let (provider, calls) = mpsc::unbounded_channel();
        let tool = HoldTool::new("hold");
        let (entered, release) = (tool.entered.clone(), tool.release.clone());
        let harness = LoopHarness::root_with_options(
            HandDriven(provider),
            inert_child(),
            vec![Arc::new(tool)],
            RootOptions {
                script_child_events: true,
                ..RootOptions::default()
            },
        );
        Self {
            harness,
            calls,
            entered,
            release,
        }
    }

    fn subagent() -> Self {
        let (provider, calls) = mpsc::unbounded_channel();
        let harness = LoopHarness::child(
            "inspect",
            HandDriven(provider),
            Vec::new(),
            ToolLimits::default(),
        );
        Self {
            harness,
            calls,
            entered: Arc::default(),
            release: Arc::default(),
        }
    }

    async fn call(&mut self) -> (PromptProjection, Stream) {
        tokio::time::timeout(Duration::from_secs(3), self.calls.recv())
            .await
            .expect("a Provider Call")
            .unwrap()
    }

    async fn until(&mut self, pred: impl FnMut(&Session) -> bool) -> Session {
        self.harness.session_until(pred).await
    }

    /// Holds the call back, and waits until the loop has published the wait.
    async fn pause(&mut self, stream: &Stream) -> Session {
        stream.send(ProviderEvent::Paused(wait())).unwrap();
        self.until(|session| session.live().provider_pause() == Some(wait()))
            .await
    }

    /// A message queued behind the call in progress.
    async fn queue(&mut self, text: &str) {
        submit(&self.harness, text).await.unwrap();
    }

    async fn cancel(&mut self) -> Session {
        let action = self.harness.cancel_action();
        self.harness.request(action).await.unwrap();
        self.until(|session| session.live().provider_pause().is_none())
            .await
    }

    /// The loop has handled everything sent to it, and started no call over it.
    async fn no_call(&mut self) {
        let model = "openai/barrier".parse().unwrap();
        self.harness.request(Action::SetModel(model)).await.unwrap();
        assert!(self.calls.try_recv().is_err(), "an unwanted Provider Call");
    }

    /// The second call of a turn: its first response used the tool, which then finished.
    async fn continuation(&mut self) -> Stream {
        self.queue("start").await;
        let (_, stream) = self.call().await;
        use_tool(&stream);
        self.entered.notified().await;
        self.release.notify_one();
        self.call().await.1
    }

    fn finish_child(&self) {
        let child = Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                self.harness.root,
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "inspect".into(),
                },
                "Inspector".into(),
            )
            .settled(RunOutcome::Completed {
                response: "child answer".into(),
            }),
        );
        seed(&self.harness.store, &child);
        self.harness.finish_child(child);
    }

    /// The call that delivers a Delegated Result which woke an idle main, or which ended the
    /// turn main was working on.
    async fn delivery(&mut self, steered: bool) -> Stream {
        if !steered {
            self.finish_child();
            return self.call().await.1;
        }
        self.queue("start").await;
        let (_, stream) = self.call().await;
        use_tool(&stream);
        self.entered.notified().await;
        self.finish_child();
        self.until(Session::has_pending_child_results).await;
        self.release.notify_one();
        self.call().await.1
    }
}

fn use_tool(stream: &Stream) {
    stream
        .send(ProviderEvent::ToolCallStarted {
            item_id: "item".into(),
            call_id: "call".into(),
            name: "hold".into(),
        })
        .unwrap();
    stream
        .send(ProviderEvent::ToolCallArgumentsDone {
            item_id: "item".into(),
            arguments: "{}".into(),
        })
        .unwrap();
    done(stream);
}

fn done(stream: &Stream) {
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
}

fn reply(stream: &Stream, text: &str) {
    stream.send(ProviderEvent::TextDelta(text.into())).unwrap();
    done(stream);
}

fn statuses(session: &Session) -> Vec<UserTurnStatus> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .map(|user| user.status())
        .collect()
}

fn deliveries(session: &Session) -> Vec<ResultDeliveryState> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().delivery),
            _ => None,
        })
        .collect()
}

fn causes(session: &Session) -> Vec<Option<InterruptCause>> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_assistant())
        .map(|turn| turn.interrupt_cause())
        .collect()
}

fn restored(session: &Session) -> Vec<String> {
    session
        .pending_restorations()
        .iter()
        .flat_map(|turn| turn.items.iter().cloned())
        .collect()
}

fn said(prompt: &PromptProjection, text: &str) -> usize {
    prompt
        .turns()
        .iter()
        .position(|turn| match turn {
            PromptTurn::User { content } | PromptTurn::Assistant { content } => {
                content.contains(text)
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("{text} is missing from {:?}", prompt.turns()))
}

#[tokio::test]
async fn a_message_stays_submitting_through_the_wait_and_a_later_one_follows_the_reply() {
    let mut main = Main::root();
    main.queue("first").await;
    let (_, stream) = main.call().await;
    let session = main.pause(&stream).await;
    assert_eq!(statuses(&session), [UserTurnStatus::Submitting]);
    // A Client that attaches now is told of the wait.
    let attached = Follower::attach(main.harness.feed.clone()).session();
    assert_eq!(attached.live().provider_pause(), Some(wait()));

    // An unrelated publish keeps the held wait.
    main.queue("second").await;
    let session = main.harness.session();
    assert_eq!(session.live().provider_pause(), Some(wait()));
    assert_eq!(
        statuses(&session),
        [UserTurnStatus::Submitting, UserTurnStatus::Ready]
    );
    main.harness.flush().await;
    let log = std::fs::read_to_string(main.harness.store.log_path(main.harness.id)).unwrap();
    assert!(log.contains("first"));
    assert!(!log.contains("RateLimited") && !log.contains("retry_at"));

    // It is not added to the held call, and no call starts over it.
    assert!(main.calls.try_recv().is_err());
    reply(&stream, "first reply");
    let (prompt, _stream) = main.call().await;
    said(&prompt, "first reply");
    said(&prompt, "second");
    let session = main.harness.session();
    assert_eq!(session.live().provider_pause(), None);
    assert_eq!(statuses(&session)[0], UserTurnStatus::Done);
}

#[tokio::test]
async fn the_wait_is_published_once_and_cleared_once() {
    let mut main = Main::root();
    let mut updates = main.harness.feed.attach(None).await.unwrap();
    main.queue("go").await;
    let (_, stream) = main.call().await;
    main.pause(&stream).await;
    stream.send(ProviderEvent::Paused(wait())).unwrap();
    reply(&stream, "done");
    main.until(|session| causes(session) == [None] && !session.has_active_assistant_turn())
        .await;
    main.no_call().await;

    let mut published = Vec::new();
    while let Ok(Ok(Some(update))) =
        tokio::time::timeout(Duration::from_millis(50), updates.recv()).await
    {
        if let SessionUpdate::Live {
            change: LiveChange::ProviderPause(pause),
            ..
        } = update
        {
            published.push(pause);
        }
    }
    assert_eq!(published, [Some(wait()), None]);
}

#[tokio::test]
async fn a_stream_that_ends_during_the_wait_clears_it() {
    let mut main = Main::root();
    main.queue("go").await;
    let (_, stream) = main.call().await;
    main.pause(&stream).await;

    drop(stream);
    let session = main
        .until(|session| session.live().provider_pause().is_none())
        .await;
    assert_eq!(statuses(&session), [UserTurnStatus::Ready]);
}

#[tokio::test]
async fn cancel_during_the_wait_of_a_message_restores_it_and_what_is_queued() {
    let mut main = Main::root();
    main.queue("first").await;
    let (_, stream) = main.call().await;
    main.pause(&stream).await;
    main.queue("second").await;

    let session = main.cancel().await;

    assert_eq!(restored(&session), ["first", "second"]);
    assert_eq!(statuses(&session), []);
    main.no_call().await;
}

#[tokio::test]
async fn a_continuation_carries_on_after_the_wait() {
    let mut main = Main::root();
    let stream = main.continuation().await;
    main.pause(&stream).await;

    reply(&stream, "carried on");
    let session = main
        .until(|session| !session.has_active_assistant_turn())
        .await;
    assert_eq!(session.live().provider_pause(), None);
    assert_eq!(causes(&session), [None]);
}

#[tokio::test]
async fn cancel_during_a_continuations_wait_interrupts_it_and_sends_what_is_queued() {
    let mut main = Main::root();
    let stream = main.continuation().await;
    main.pause(&stream).await;
    main.queue("next").await;

    let session = main.cancel().await;

    assert_eq!(causes(&session), [Some(InterruptCause::UserStop)]);
    assert!(restored(&session).is_empty());
    let (prompt, _stream) = main.call().await;
    said(&prompt, "next");
}

#[tokio::test]
async fn send_now_during_a_continuations_wait_ends_it() {
    let mut main = Main::root();
    let stream = main.continuation().await;
    main.pause(&stream).await;
    main.queue("now").await;

    main.harness.send(Action::SendQueued);

    let (prompt, _stream) = main.call().await;
    said(&prompt, "now");
    let session = main.harness.session();
    assert_eq!(session.live().provider_pause(), None);
    assert_eq!(causes(&session)[0], Some(InterruptCause::Steering));
}

#[tokio::test]
async fn a_delivery_carries_on_after_the_wait() {
    for steered in [false, true] {
        let mut main = Main::root();
        let stream = main.delivery(steered).await;
        let session = main.pause(&stream).await;
        assert_eq!(deliveries(&session), [ResultDeliveryState::Submitting]);

        reply(&stream, "read it");
        let session = main
            .until(|session| {
                !session.has_active_assistant_turn()
                    && deliveries(session) == [ResultDeliveryState::Accepted]
            })
            .await;
        assert_eq!(session.live().provider_pause(), None);
    }
}

#[tokio::test]
async fn cancel_during_a_deliverys_wait_restores_what_is_queued_and_starts_nothing() {
    for steered in [false, true] {
        let mut main = Main::root();
        let stream = main.delivery(steered).await;
        main.pause(&stream).await;
        main.queue("queued").await;

        let session = main.cancel().await;

        assert_eq!(deliveries(&session), [ResultDeliveryState::Pending]);
        assert_eq!(restored(&session), ["queued"], "steered: {steered}");
        assert!(!statuses(&session).contains(&UserTurnStatus::Ready));
        let cut: &[_] = if steered {
            &[Some(InterruptCause::Steering)]
        } else {
            &[]
        };
        assert_eq!(causes(&session), cut);
        main.no_call().await;
    }
}

#[tokio::test]
async fn a_subagents_first_call_carries_on_after_the_wait() {
    let mut main = Main::subagent();
    let (_, stream) = main.call().await;
    main.pause(&stream).await;

    reply(&stream, "found it");
    let session = main.harness.run_ended().await.unwrap();
    assert_eq!(session.live().provider_pause(), None);
    assert!(matches!(
        session.delegation().unwrap().outcome(),
        Some(RunOutcome::Completed { response }) if response == "found it"
    ));
}

#[tokio::test]
async fn cancel_during_a_subagents_first_wait_ends_its_assignment() {
    let mut main = Main::subagent();
    let (_, stream) = main.call().await;
    main.pause(&stream).await;

    let session = main.cancel().await;
    assert!(restored(&session).is_empty());

    let session = main.harness.run_ended().await.unwrap();
    assert_eq!(session.live().provider_pause(), None);
    assert!(matches!(
        session.delegation().unwrap().outcome(),
        Some(RunOutcome::Cancelled { .. })
    ));
    assert!(main.calls.try_recv().is_err());
}
