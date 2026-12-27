//! Loop-harness helpers that tests outside this module drive a root with.

use super::LoopHarness;
use crate::agent::agent_loop::*;
use crate::agent::projection::PromptProjection;
use crate::agent::protocol::Reply;
use crate::agent::types::{Turn, TurnStatus};
use crate::config::ModelId;
use crate::provider::types::ProviderEvent;
use futures::StreamExt;
use std::pin::Pin;
use tokio::sync::oneshot;

pub(crate) struct ChildProvider(
    pub(crate) mpsc::UnboundedSender<(uuid::Uuid, CallSettings, PromptProjection)>,
);
impl Provider for ChildProvider {
    async fn stream(
        &self,
        scope: &crate::provider::types::CallScope,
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

pub(crate) fn model(id: &str) -> ModelId {
    id.parse().unwrap()
}

pub(crate) fn inert_child() -> Arc<ChildProvider> {
    Arc::new(ChildProvider(mpsc::unbounded_channel().0))
}

/// Sends `text` as a submission and returns the receiver of its reply.
pub(crate) fn submit(
    harness: &LoopHarness,
    text: &str,
) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
    harness.request(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: text.into(),
    })
}

/// Switches the Model and waits for the loop's reply. A root with no turns stores no Model and
/// writes no line, so the change restarts the Feed: the next Snapshot holds the Model.
pub(crate) async fn switch_to(harness: &mut LoopHarness, wanted: ModelId) {
    let reply = reply_of(harness.request(Action::SetModel(wanted))).await;
    assert!(
        matches!(reply, crate::agent::protocol::Reply::Accepted { .. }),
        "{reply:?}"
    );
}

/// Submits `text` and waits until its answer is finalized.
pub(crate) async fn run_turn(harness: &mut LoopHarness, text: &str) {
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
