use crate::projection::PromptProjection;
use crate::types::CallSettings;
use futures::Stream;
use std::future::Future;
use std::pin::Pin;
use uuid::Uuid;

use super::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
};

/// Abstraction over LLM provider wire formats.
///
/// Takes our types and returns our types. Mapping to/from provider-specific
/// request and stream types happens inside the impl and nowhere else.
///
/// Implementations are expected to return a finite stream of `ProviderEvent`s
/// that ends with either `Done` or `Error`. The stream must be `Send` so it
/// can be held across await points in the agent loop.
pub trait Provider {
    /// Start a new streaming completion from the provider.
    ///
    /// # Arguments
    /// * `scope` — the Session the call serves and where it runs
    /// * `prompt` — the provider-facing prompt projection for this call
    /// * `settings` — per-call model and reasoning-effort configuration
    ///
    /// # Returns
    /// A `Send` stream of `ProviderEvent`s. The stream is consumed by the
    /// agent loop until it yields `Done` or `Error`, or until the user
    /// sends a `Cancel` command.
    fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send;

    /// The Session ended (its loop closed, or left for another provider): drop
    /// anything held for it. Sync, so a drop-based clean-up fits; does nothing by default.
    fn end_session(&self, _session_id: Uuid) {}

    /// Why this provider cannot make calls until a credential exists, if so: it stands in for
    /// one whose credential is missing. A switch to its own Provider Profile replaces it.
    fn unavailable(&self) -> Option<&str> {
        None
    }

    /// Which API family serves `model` (the model name without its provider profile).
    /// Defaults to `Responses`; a provider that cannot tell keeps that behaviour.
    fn model_endpoint(&self, _model: &str) -> impl Future<Output = ModelEndpoint> + Send {
        async { ModelEndpoint::Responses }
    }

    /// Ask a Decisions Model typed questions about `request.state`. Only called when
    /// `model_endpoint` returned `Decisions`. The caller sets no timeout: the provider bounds each
    /// request, and the call may take longer while it waits out a Provider Pause.
    fn decide(
        &self,
        _model: &str,
        _request: &DecisionRequest,
    ) -> impl Future<Output = Result<DecisionAnswers, ProviderError>> + Send {
        async {
            Err(ProviderError::Internal(
                "decisions not supported by this provider".to_string(),
            ))
        }
    }
}

impl<P: Provider + Send + Sync> Provider for std::sync::Arc<P> {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        self.as_ref().stream(scope, projection, settings).await
    }

    fn end_session(&self, session_id: Uuid) {
        self.as_ref().end_session(session_id);
    }

    fn unavailable(&self) -> Option<&str> {
        self.as_ref().unavailable()
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        self.as_ref().model_endpoint(model).await
    }

    async fn decide(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        self.as_ref().decide(model, request).await
    }
}
