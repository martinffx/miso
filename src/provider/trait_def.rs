use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use futures::Stream;
use std::future::Future;
use std::pin::Pin;
use uuid::Uuid;

use super::types::ProviderEvent;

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
    /// * `prompt` — the provider-facing prompt projection for this call
    /// * `settings` — per-call model and reasoning-effort configuration
    ///
    /// # Returns
    /// A `Send` stream of `ProviderEvent`s. The stream is consumed by the
    /// agent loop until it yields `Done` or `Error`, or until the user
    /// sends a `Cancel` command.
    fn stream(
        &self,
        session_id: Uuid,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send;
}

impl<P: Provider + Send + Sync> Provider for std::sync::Arc<P> {
    async fn stream(
        &self,
        session_id: Uuid,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        self.as_ref().stream(session_id, projection, settings).await
    }
}
