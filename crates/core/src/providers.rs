//! How the Agent finds the provider for a Provider Profile, and each profile's Credential status.

use crate::config::ProviderId;
use crate::credentials::CredentialStatus;
use crate::provider::types::ProviderError;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// A native provider may be shared. An external conversation has one owner.
/// A stored transcript whose runtime cannot start remains open for inspection.
pub enum SessionDriver<P> {
    Native(P),
    Acp(Result<Box<dyn crate::acp::AcpClient>, String>),
}

impl<P> From<P> for SessionDriver<P> {
    fn from(provider: P) -> Self {
        Self::Native(provider)
    }
}

/// The providers a loop can call. `get` returns a boxed future, so a caller holds one as
/// [`SharedProviders`] and stays generic only over the provider it streams from.
pub trait Providers: Send + Sync {
    /// What `get` hands out: a `Provider`.
    type Provider;

    /// The provider for `provider`, built (and its credential resolved) if need be.
    fn get(&self, provider: ProviderId) -> ProviderFuture<'_, Self::Provider>;

    /// `provider`'s local Credential status.
    fn credential_status(&self, provider: &ProviderId) -> CredentialStatus;

    /// Each Provider Profile's local Credential status.
    fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)>;
}

pub type ProviderFuture<'a, P> =
    Pin<Box<dyn Future<Output = Result<P, ProviderError>> + Send + 'a>>;

pub type SharedProviders<P> = Arc<dyn Providers<Provider = P>>;
