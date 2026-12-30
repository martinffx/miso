//! `Providers` built from closures, for the loop's tests.

use miso_core::config::ProviderId;
use miso_core::credentials::CredentialStatus;
use miso_core::protocol::AgentError;
use miso_core::provider::types::ProviderError;
use miso_core::providers::{ProviderFuture, Providers, SharedProviders};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

type Resolving<P> = Pin<Box<dyn Future<Output = Result<P, AgentError>> + Send>>;

pub struct FakeProviders<P> {
    resolve: Box<dyn Fn(ProviderId) -> Resolving<P> + Send + Sync>,
    statuses: Box<dyn Fn() -> Vec<(ProviderId, CredentialStatus)> + Send + Sync>,
    status: Box<dyn Fn(ProviderId) -> CredentialStatus + Send + Sync>,
}

impl<P: 'static> FakeProviders<P> {
    pub fn shared(
        resolve: impl Fn(ProviderId) -> Resolving<P> + Send + Sync + 'static,
        statuses: impl Fn() -> Vec<(ProviderId, CredentialStatus)> + Send + Sync + 'static,
        status: impl Fn(ProviderId) -> CredentialStatus + Send + Sync + 'static,
    ) -> SharedProviders<P> {
        Arc::new(Self {
            resolve: Box::new(resolve),
            statuses: Box::new(statuses),
            status: Box::new(status),
        })
    }

    /// Providers for a provider switch: `statuses` is what `/model` answers with.
    pub fn switch(
        resolve: impl Fn(ProviderId) -> Resolving<P> + Send + Sync + 'static,
        statuses: impl Fn() -> Vec<(ProviderId, CredentialStatus)> + Send + Sync + 'static,
    ) -> SharedProviders<P> {
        Self::shared(resolve, statuses, |_| CredentialStatus::Available)
    }

    /// Providers that only build, for a coordinator.
    pub fn resolving<Fut>(
        resolve: impl Fn(ProviderId) -> Fut + Send + Sync + 'static,
    ) -> SharedProviders<P>
    where
        Fut: Future<Output = Result<P, AgentError>> + Send + 'static,
    {
        Self::switch(move |provider| Box::pin(resolve(provider)), Vec::new)
    }
}

impl<P> Providers for FakeProviders<P> {
    type Provider = P;

    fn get(&self, provider: ProviderId) -> ProviderFuture<'_, P> {
        let resolving = (self.resolve)(provider);
        Box::pin(async move {
            resolving.await.map_err(|error| match error {
                AgentError::Provider(error) => error,
                other => ProviderError::Internal(other.to_string()),
            })
        })
    }

    fn credential_status(&self, provider: &ProviderId) -> CredentialStatus {
        (self.status)(provider.clone())
    }

    fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)> {
        (self.statuses)()
    }
}
