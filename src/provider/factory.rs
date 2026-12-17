use crate::agent::projection::PromptProjection;
use crate::auth::{CredentialStatus, Readiness, ResolvedAuth, credential_status};
use crate::config::{Config, ProviderKind};
use crate::provider::claude_agent::ClaudeAgentProvider;
use crate::provider::cloudflare::CloudflareProvider;
use crate::provider::openai::OpenAiProvider;
use crate::provider::openrouter::OpenRouterProvider;
use crate::provider::trait_def::Provider;
use crate::provider::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
};
use futures::Stream;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{Mutex, OnceCell};
use uuid::Uuid;

#[derive(Debug)]
pub enum ActiveProvider {
    OpenAi(OpenAiProvider),
    OpenRouter(OpenRouterProvider),
    ClaudeAgent(ClaudeAgentProvider),
    Cloudflare(CloudflareProvider),
    /// Stands in for a provider whose credential is missing or unusable, so a Session on it can still open
    /// and switch away. Its one call fails with this reason, which names the fix. The pool never
    /// holds one, so a login made later is picked up.
    Unavailable(String),
}

/// Providers resolve in well under this even for a full network OAuth refresh
/// (which carries its own shorter internal timeout); it exists only as an
/// outer bound so one hung resolution can never wait forever.
const PROVIDER_RESOLUTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

const MISSING_CLOUDFLARE_URL: &str = "set [cloudflare] url in miso.toml";

type ProviderCell = Arc<OnceCell<Arc<ActiveProvider>>>;

/// Process-local provider instances keyed by configured provider identity.
/// Models and reasoning effort remain per-call settings. Each key's `OnceCell`
/// resolves independently, so one slow or hung build never blocks lookups for
/// an already-cached or differently-keyed provider; a failed build is not
/// cached and can be retried on the next call.
#[derive(Clone, Debug)]
pub struct ProviderPool {
    providers: Arc<Mutex<HashMap<String, ProviderCell>>>,
    auth_path: PathBuf,
    /// The startup Config: `[cloudflare]` and other provider sections reach every build; a
    /// change to them takes effect after a restart.
    config: Arc<Config>,
}

impl ProviderPool {
    pub fn new(
        provider: &str,
        root: Arc<ActiveProvider>,
        auth_path: PathBuf,
        config: &Config,
    ) -> Self {
        let cell = OnceCell::new();
        // `set` cannot fail on a freshly constructed cell.
        let _ = cell.set(root);
        Self {
            providers: Arc::new(Mutex::new(HashMap::from([(
                provider.to_string(),
                Arc::new(cell),
            )]))),
            auth_path,
            config: Arc::new(config.clone()),
        }
    }

    /// A pool that resolves each provider on first use, from the startup Config.
    pub fn from_config(auth_path: PathBuf, config: &Config) -> Self {
        Self {
            providers: Arc::default(),
            auth_path,
            config: Arc::new(config.clone()),
        }
    }

    /// Test constructor: a pool that already holds `root` for `provider`.
    #[cfg(test)]
    pub(crate) fn seeded(provider: &str, root: Arc<ActiveProvider>, auth_path: PathBuf) -> Self {
        Self::new(provider, root, auth_path, &Config::default())
    }

    /// Resolve credentials only for an uncached provider, without a fallback.
    pub async fn get(&self, provider: &str) -> Result<Arc<ActiveProvider>, ProviderError> {
        self.get_with(provider, || async {
            let kind = crate::config::ProviderKind::parse(provider)
                .map_err(|err| ProviderError::Configuration(err.to_string()))?;
            // Only the provider matters in this pairing; the model is a placeholder.
            let config = Config {
                model: crate::config::ModelId::from_legacy(kind, Config::default().model.model()),
                ..(*self.config).clone()
            };
            let store = crate::auth::load_auth_store(&self.auth_path).map_err(|err| {
                tracing::warn!(provider = %provider, error = %err, "failed to load auth store");
                ProviderError::Credential(format!(
                    "credentials unavailable for provider {provider}"
                ))
            })?;
            let auth = crate::auth::resolve_credentials_for_startup(
                &config,
                &store,
                &self.auth_path,
            )
            .await
            .map_err(|err| {
                tracing::warn!(provider = %provider, error = %err, "credential resolution failed");
                ProviderError::Credential(format!(
                    "credentials unavailable for provider {provider}"
                ))
            })?;
            build_provider(&config, &auth, &self.auth_path)
        })
        .await
    }

    /// Like `get`, but a provider whose credential is missing or cannot be used (an expired login
    /// that does not refresh, say) becomes `Unavailable` instead of an error. Any other failure,
    /// an unreadable auth store among them, stays one. The result is never cached.
    pub async fn get_or_unavailable(
        &self,
        kind: ProviderKind,
    ) -> Result<Arc<ActiveProvider>, ProviderError> {
        match self.get(kind.as_str()).await {
            Err(ProviderError::Credential(_)) => {
                let store = crate::auth::load_auth_store(&self.auth_path)
                    .map_err(|err| ProviderError::Credential(err.to_string()))?;
                let status =
                    crate::auth::credential_status(kind, &store, |name| std::env::var(name).ok());
                let problem = match status.readiness(kind) {
                    Readiness::Blocked(hint) => format!("{kind} has no credential: {hint}"),
                    Readiness::Ready | Readiness::Unchecked(_) => format!(
                        "the {kind} credential could not be used; run 'miso auth {kind}' to sign in again"
                    ),
                };
                Ok(Arc::new(ActiveProvider::Unavailable(format!(
                    "{problem}; or switch provider with /provider"
                ))))
            }
            other => other,
        }
    }

    /// Each provider kind's local Credential status from the auth store and the environment.
    pub fn statuses(&self) -> Vec<(ProviderKind, CredentialStatus)> {
        self.statuses_with(|name| std::env::var(name).ok())
    }

    fn statuses_with(
        &self,
        mut get_env: impl FnMut(&str) -> Option<String>,
    ) -> Vec<(ProviderKind, CredentialStatus)> {
        let store = match crate::auth::load_auth_store(&self.auth_path) {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load auth store for provider statuses");
                Default::default()
            }
        };
        ProviderKind::ALL
            .iter()
            .map(|&kind| {
                let status = credential_status(kind, &store, &mut get_env);
                (kind, self.with_config_hint(kind, status))
            })
            .collect()
    }

    /// Cloudflare is usable only with a `[cloudflare] url`; its missing-url hint follows the
    /// token hint when both are missing.
    fn with_config_hint(&self, kind: ProviderKind, status: CredentialStatus) -> CredentialStatus {
        if kind != ProviderKind::Cloudflare || self.config.cloudflare.is_some() {
            return status;
        }
        let url_hint = format!("{MISSING_CLOUDFLARE_URL}, then /restart");
        CredentialStatus::Missing {
            hint: match status {
                CredentialStatus::Available => url_hint,
                CredentialStatus::Missing { hint } => format!("{hint}; {url_hint}"),
            },
        }
    }

    async fn get_with<F, Fut>(
        &self,
        provider: &str,
        build: F,
    ) -> Result<Arc<ActiveProvider>, ProviderError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<ActiveProvider, ProviderError>>,
    {
        // Only the map entry lookup/insert holds the lock; the (possibly slow,
        // possibly network-bound) build itself runs after it's released, so
        // resolving one provider never blocks a concurrent lookup of another.
        let cell = {
            let mut providers = self.providers.lock().await;
            providers
                .entry(provider.to_string())
                .or_insert_with(|| Arc::new(OnceCell::new()))
                .clone()
        };
        cell.get_or_try_init(|| async {
            match tokio::time::timeout(PROVIDER_RESOLUTION_TIMEOUT, build()).await {
                Ok(result) => result.map(Arc::new),
                Err(_) => Err(ProviderError::Credential(
                    "timed out resolving provider credentials".into(),
                )),
            }
        })
        .await
        .cloned()
    }
}

pub fn build_provider(
    config: &Config,
    auth: &ResolvedAuth,
    auth_path: &Path,
) -> Result<ActiveProvider, ProviderError> {
    // `config.model.provider()` is a `ProviderKind`, parsed exhaustively from
    // the supported provider strings at config-load time, so there is no
    // "unknown provider" arm left to handle here: only a provider/credential
    // mismatch remains possible.
    match (config.model.provider(), auth) {
        (ProviderKind::OpenAi, ResolvedAuth::OpenAiApiKey { key }) => Ok(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(key.clone())?,
        )),
        (ProviderKind::OpenAi, ResolvedAuth::OpenAiOAuth(credentials)) => {
            Ok(ActiveProvider::OpenAi(OpenAiProvider::for_oauth(
                credentials.clone(),
                auth_path.to_path_buf(),
            )?))
        }
        (ProviderKind::OpenAi, _) => Err(ProviderError::Configuration(
            "OpenAI credentials must be an API key or an OAuth session".to_string(),
        )),
        (ProviderKind::OpenRouter, ResolvedAuth::OpenRouterApiKey { key }) => Ok(
            ActiveProvider::OpenRouter(OpenRouterProvider::new(key.clone())?),
        ),
        (ProviderKind::OpenRouter, _) => Err(ProviderError::Configuration(
            "OpenRouter credentials must be an API key".to_string(),
        )),
        (ProviderKind::ClaudeAgent, ResolvedAuth::ClaudeCode) => Ok(ActiveProvider::ClaudeAgent(
            ClaudeAgentProvider::new(config.claude_code_prompt),
        )),
        (ProviderKind::ClaudeAgent, _) => Err(ProviderError::Configuration(
            "claude-agent takes no stored credential".to_string(),
        )),
        (ProviderKind::Cloudflare, ResolvedAuth::CloudflareToken { token }) => {
            match &config.cloudflare {
                Some(cloudflare) => Ok(ActiveProvider::Cloudflare(CloudflareProvider::new(
                    token.clone(),
                    cloudflare,
                )?)),
                None => Err(ProviderError::Configuration(
                    MISSING_CLOUDFLARE_URL.to_string(),
                )),
            }
        }
        (ProviderKind::Cloudflare, _) => Err(ProviderError::Configuration(
            "Cloudflare credentials must be an API token".to_string(),
        )),
    }
}

impl Provider for ActiveProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &crate::agent::types::CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        match self {
            ActiveProvider::OpenAi(provider) => provider.stream(scope, projection, settings).await,
            ActiveProvider::OpenRouter(provider) => {
                provider.stream(scope, projection, settings).await
            }
            ActiveProvider::ClaudeAgent(provider) => {
                provider.stream(scope, projection, settings).await
            }
            ActiveProvider::Cloudflare(provider) => {
                provider.stream(scope, projection, settings).await
            }
            ActiveProvider::Unavailable(reason) => {
                Box::pin(futures::stream::once(std::future::ready(
                    ProviderEvent::Error(ProviderError::Credential(reason.clone())),
                )))
            }
        }
    }

    fn unavailable(&self) -> Option<&str> {
        match self {
            ActiveProvider::Unavailable(reason) => Some(reason),
            _ => None,
        }
    }

    fn end_session(&self, session_id: Uuid) {
        match self {
            ActiveProvider::OpenAi(provider) => provider.end_session(session_id),
            ActiveProvider::OpenRouter(provider) => provider.end_session(session_id),
            ActiveProvider::ClaudeAgent(provider) => provider.end_session(session_id),
            ActiveProvider::Cloudflare(provider) => provider.end_session(session_id),
            ActiveProvider::Unavailable(_) => {}
        }
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        match self {
            ActiveProvider::OpenAi(provider) => provider.model_endpoint(model).await,
            ActiveProvider::OpenRouter(provider) => provider.model_endpoint(model).await,
            ActiveProvider::ClaudeAgent(provider) => provider.model_endpoint(model).await,
            ActiveProvider::Cloudflare(provider) => provider.model_endpoint(model).await,
            ActiveProvider::Unavailable(_) => ModelEndpoint::Responses,
        }
    }

    async fn decide(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        match self {
            ActiveProvider::OpenAi(provider) => provider.decide(model, request).await,
            ActiveProvider::OpenRouter(provider) => provider.decide(model, request).await,
            ActiveProvider::ClaudeAgent(provider) => provider.decide(model, request).await,
            ActiveProvider::Cloudflare(provider) => provider.decide(model, request).await,
            ActiveProvider::Unavailable(reason) => Err(ProviderError::Credential(reason.clone())),
        }
    }
}

#[cfg(test)]
mod tests;
