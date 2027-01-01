use super::*;
use miso_core::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};

pub(crate) enum StreamScript {
    Finite(Vec<ProviderEvent>),
    Hanging(Vec<ProviderEvent>),
    Gated(Vec<ProviderEvent>, Arc<Notify>, ProviderEvent),
    GatedEof(Vec<ProviderEvent>, Arc<Notify>),
    /// Yields the first events, waits for the release, yields the rest, then never ends.
    Staged(Vec<ProviderEvent>, Arc<Notify>, Vec<ProviderEvent>),
}

#[derive(Clone, Default)]
pub(crate) struct ProviderObservations {
    pub(crate) prompts: Arc<Mutex<Vec<Vec<PromptTurn>>>>,
    pub(crate) tool_names: Arc<Mutex<Vec<Vec<String>>>>,
    pub(crate) runtime_contexts: Arc<Mutex<Vec<miso_core::projection::RuntimeContext>>>,
    pub(crate) system_contexts: Arc<Mutex<Vec<String>>>,
    pub(crate) session_ids: Arc<Mutex<Vec<Uuid>>>,
    pub(crate) settings: Arc<Mutex<Vec<CallSettings>>>,
}

pub(crate) struct ScriptedProvider {
    pub(crate) scripts: Arc<Mutex<VecDeque<StreamScript>>>,
    pub(crate) observations: ProviderObservations,
}

/// A `write` that never finishes on its own: it holds its slot until the loop cancels it, then
/// settles as cancelled. A test can thus see an admitted call in flight, and stopping the loop
/// drains it.
pub(crate) struct HeldWrite {
    definition: ToolDefinition,
}

impl HeldWrite {
    pub(crate) fn new() -> Self {
        Self {
            definition: ToolDefinition {
                name: "write".to_string(),
                description: "holds a write open".to_string(),
                parameters: serde_json::json!({"type": "object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
        }
    }
}

#[async_trait::async_trait]
impl Tool for HeldWrite {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        context.permission(GateRequest::new(arguments)).await?;
        context.cancelled().await;
        Err(ToolError::cancelled())
    }
}

pub(crate) struct BlockingStartupProvider;

pub(crate) struct ImmediatePendingStreamProvider {
    pub(crate) observations: ProviderObservations,
    pub(crate) stream_ready: Arc<Notify>,
}

pub(crate) struct DelayedDoneProvider {
    pub(crate) observations: ProviderObservations,
    pub(crate) release_done: Arc<Notify>,
    pub(crate) calls: Arc<Mutex<usize>>,
}

pub(crate) struct GatedEventProvider {
    pub(crate) before_release: ProviderEvent,
    pub(crate) after_release: ProviderEvent,
    pub(crate) release: Arc<Notify>,
}

impl ScriptedProvider {
    pub(crate) fn new(scripts: Vec<StreamScript>, observations: ProviderObservations) -> Self {
        Self {
            scripts: Arc::new(Mutex::new(scripts.into())),
            observations,
        }
    }
}

impl Provider for BlockingStartupProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _projection: &PromptProjection,
        _settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        async move {
            futures::future::pending::<()>().await;
            Box::pin(stream::iter(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

impl Provider for ImmediatePendingStreamProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        scope: &miso_core::provider::types::CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        self.observations
            .prompts
            .lock()
            .unwrap()
            .push(projection.turns().to_vec());
        self.observations
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
        self.observations
            .system_contexts
            .lock()
            .unwrap()
            .push(projection.system_context().rendered().to_string());
        self.observations
            .session_ids
            .lock()
            .unwrap()
            .push(scope.session_id);
        self.observations
            .settings
            .lock()
            .unwrap()
            .push(settings.clone());
        let stream_ready = self.stream_ready.clone();

        async move {
            stream_ready.notify_one();
            Box::pin(futures::stream::pending())
                as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

impl Provider for DelayedDoneProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        scope: &miso_core::provider::types::CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        self.observations
            .prompts
            .lock()
            .unwrap()
            .push(projection.turns().to_vec());
        self.observations
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
        self.observations
            .system_contexts
            .lock()
            .unwrap()
            .push(projection.system_context().rendered().to_string());
        self.observations
            .session_ids
            .lock()
            .unwrap()
            .push(scope.session_id);
        self.observations
            .settings
            .lock()
            .unwrap()
            .push(settings.clone());
        let call = {
            let mut calls = self.calls.lock().unwrap();
            let call = *calls;
            *calls += 1;
            call
        };
        let release_done = self.release_done.clone();

        async move {
            if call == 0 {
                Box::pin(async_stream! {
                    yield ProviderEvent::ToolCallStarted {
                        item_id: "fc_1".to_string(),
                        call_id: "call_1".to_string(),
                        name: "read".to_string(),
                    };
                    yield ProviderEvent::ToolCallArgumentsDone {
                        item_id: "fc_1".to_string(),
                        arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
                    };
                    release_done.notified().await;
                    yield ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    };
                }) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            } else {
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }
}

impl Provider for GatedEventProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _projection: &PromptProjection,
        _settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        let before_release = self.before_release.clone();
        let after_release = self.after_release.clone();
        let release = self.release.clone();

        async move {
            Box::pin(async_stream! {
                yield before_release;
                release.notified().await;
                yield after_release;
                futures::future::pending::<()>().await;
            }) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

impl Provider for ScriptedProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        scope: &miso_core::provider::types::CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        self.observations
            .runtime_contexts
            .lock()
            .unwrap()
            .push(projection.runtime_context().clone());
        self.observations
            .prompts
            .lock()
            .unwrap()
            .push(projection.turns().to_vec());
        self.observations
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
        self.observations
            .system_contexts
            .lock()
            .unwrap()
            .push(projection.system_context().rendered().to_string());
        self.observations
            .session_ids
            .lock()
            .unwrap()
            .push(scope.session_id);
        self.observations
            .settings
            .lock()
            .unwrap()
            .push(settings.clone());
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]));

        async move {
            match script {
                StreamScript::Gated(events, release, last) => Box::pin(async_stream! {
                    for event in events { yield event; }
                    release.notified().await;
                    yield last;
                })
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
                StreamScript::GatedEof(events, release) => Box::pin(async_stream! {
                    for event in events { yield event; }
                    release.notified().await;
                })
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
                StreamScript::Staged(first, release, rest) => Box::pin(async_stream! {
                    for event in first { yield event; }
                    release.notified().await;
                    for event in rest { yield event; }
                    futures::future::pending::<()>().await;
                })
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
                StreamScript::Finite(events) => Box::pin(stream::iter(events))
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
                StreamScript::Hanging(events) => {
                    Box::pin(stream::iter(events).chain(futures::stream::pending()))
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }
}
