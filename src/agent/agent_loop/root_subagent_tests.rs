use super::harness::{HoldTool, LoopHarness, RootCommands, cancel_latest, root_channel, seed};
use super::root_subagents::CoordinatorFactory;
use super::*;
use crate::agent::live_session::{SessionView, StartupSessionMode};
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::subagents::ChildEvent;
use crate::agent::types::RunOutcome;
use crate::project::Project;
use crate::provider::types::ProviderEvent;
use crate::provider::types::StopReason;
use crate::session_store::SessionStore;
use futures::StreamExt;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct RootProvider(pub(super) AtomicUsize, pub(super) bool);
impl Provider for RootProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
            return futures::future::pending().await;
        }
        let mut events = vec![
            ProviderEvent::ToolCallStarted {
                item_id: "spawn-item".into(),
                call_id: "actual-spawn-call".into(),
                name: "spawn_agent".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "spawn-item".into(),
                arguments: r#"{"description":"inspection","prompt":"inspect @literal"}"#.into(),
            },
        ];
        if self.1 {
            events.push(ProviderEvent::ToolCallStarted {
                item_id: "commit-item".into(),
                call_id: "commit-call".into(),
                name: "commit".into(),
            });
            events.push(ProviderEvent::ToolCallArgumentsDone {
                item_id: "commit-item".into(),
                arguments: "{}".into(),
            });
        }
        events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        Box::pin(futures::stream::iter(events))
    }
}
pub(super) struct ChildProvider(
    pub(super) mpsc::UnboundedSender<(uuid::Uuid, CallSettings, PromptProjection)>,
);
impl Provider for ChildProvider {
    async fn stream(
        &self,
        id: uuid::Uuid,
        prompt: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.0.send((id, settings.clone(), prompt.clone())).unwrap();
        Box::pin(
            futures::stream::iter(vec![ProviderEvent::TextDelta("child partial".into())])
                .chain(futures::stream::pending()),
        )
    }
}

/// A child provider whose single response completes at once.
pub(super) struct CompletingChild;
impl Provider for CompletingChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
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

struct DeliveryProvider(
    mpsc::UnboundedSender<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>,
);
impl Provider for DeliveryProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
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

pub(super) fn terminal_child(parent: uuid::Uuid, outcome: RunOutcome) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};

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

/// Waits until the root's published Session lists child `id` in its live state.
async fn child_listed(view: &mut crate::agent::live_session::SessionView, id: uuid::Uuid) {
    let listed = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        view.wait_for(|session| {
            session
                .live()
                .children()
                .iter()
                .any(|(known, _)| *known == id)
        }),
    )
    .await
    .expect("the root lists the child");
    assert!(listed);
}

async fn next_delivery_event(view: &mut SessionView, matches: impl FnMut(&Session) -> bool) {
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), view.wait_for(matches))
            .await
            .expect("runtime reached expected boundary"),
        "the Live Session ended before the expected boundary"
    );
}

struct UnusedProvider;
impl Provider for UnusedProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::pending())
    }
}

struct CommitTool {
    definition: crate::tool::ToolDefinition,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
#[async_trait::async_trait]
impl crate::tool::Tool for CommitTool {
    fn definition(&self) -> &crate::tool::ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: crate::tool::ToolContext,
    ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
        context
            .permission(crate::tool::GateRequest::new(args))
            .await?;
        context.cancellation.begin_commit()?;
        self.entered.notify_one();
        self.release.notified().await;
        Ok("committed".into())
    }
}

mod cancellation_and_listing;
mod child_delivery;
mod closed_coordinator;
mod new_session_and_launch;
mod root_runtime_lifecycle;
