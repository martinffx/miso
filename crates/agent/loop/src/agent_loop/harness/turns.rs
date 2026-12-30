//! Loop-harness helpers that tests outside this module drive a root with.

use super::LoopHarness;
use crate::agent_loop::*;
use futures::StreamExt;
use miso_core::config::ModelId;
use miso_core::projection::PromptProjection;
use miso_core::protocol::Reply;
use miso_core::provider::types::{ProviderEvent, StopReason};
use miso_core::types::{
    AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome, Turn, TurnStatus,
};
use std::pin::Pin;
use tokio::sync::oneshot;

pub struct ChildProvider(pub mpsc::UnboundedSender<(uuid::Uuid, CallSettings, PromptProjection)>);
impl Provider for ChildProvider {
    async fn stream(
        &self,
        scope: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.0
            .send((scope.session_id, settings.clone(), prompt.clone()))
            .unwrap();
        Box::pin(
            futures::stream::iter(vec![ProviderEvent::TextDelta("child partial".into())])
                .chain(futures::stream::pending()),
        )
    }
}

pub(crate) async fn reply_of(receiver: oneshot::Receiver<Reply>) -> Reply {
    tokio::time::timeout(std::time::Duration::from_secs(3), receiver)
        .await
        .expect("a reply arrives")
        .expect("the reply is sent")
}

pub fn model(id: &str) -> ModelId {
    id.parse().unwrap()
}

pub fn inert_child() -> Arc<ChildProvider> {
    Arc::new(ChildProvider(mpsc::unbounded_channel().0))
}

/// Sends `text` as a submission and returns the receiver of its reply.
pub(crate) fn submit(
    harness: &LoopHarness,
    text: &str,
) -> tokio::sync::oneshot::Receiver<miso_core::protocol::Reply> {
    harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    })
}

/// Switches the Model and waits for the loop's reply. A root with no turns stores no Model and
/// writes no line, so the change restarts the Feed: the next Snapshot holds the Model.
pub async fn switch_to(harness: &mut LoopHarness, wanted: ModelId) {
    let reply = reply_of(harness.request(Action::SetModel(wanted))).await;
    assert!(
        matches!(reply, miso_core::protocol::Reply::Accepted { .. }),
        "{reply:?}"
    );
}

/// Submits `text` and waits until its answer is finalized.
pub async fn run_turn(harness: &mut LoopHarness, text: &str) {
    let before = harness.session().turns().len();
    submit(harness, text);
    harness
        .session_until(|session| {
            session.turns().len() >= before + 2
                && matches!(session.turns().last().map(|turn| &**turn),
                    Some(Turn::Assistant(t)) if t.status() == TurnStatus::Finalized)
        })
        .await;
}

/// A child provider whose single response completes at once.
pub(crate) struct CompletingChild;
impl Provider for CompletingChild {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::iter(vec![
            ProviderEvent::TextDelta("done".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]))
    }
}

/// Hands the test each call's prompt and the sender that drives its stream.
pub(crate) struct DeliveryProvider(
    pub(crate) mpsc::UnboundedSender<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>,
);
impl Provider for DeliveryProvider {
    async fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.0.send((prompt.clone(), tx)).unwrap();
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

/// The Session of a Subagent of `parent` whose Assignment settled with `outcome`.
pub(crate) fn terminal_child(parent: uuid::Uuid, outcome: RunOutcome) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent,
            "receipt-unchanged".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "Inspector".into(),
        )
        .settled(outcome),
    )
}
