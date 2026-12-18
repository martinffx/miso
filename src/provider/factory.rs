use crate::agent::projection::PromptProjection;
use crate::auth::{CredentialStatus, Readiness, ResolvedAuth, SecretValue, credential_status};
use crate::config::{
    Config, CredentialHeader, Endpoint, LEGACY_OPENAI_PROVIDER, OPENROUTER_PROVIDER,
    ProviderDefinition, ProviderDefinitionKind, ProviderId, ProviderKind, ProviderTable,
};
use crate::provider::chat_client::ChatClient;
use crate::provider::claude_agent::ClaudeAgentProvider;
use crate::provider::openai::OpenAiProvider;
use crate::provider::openrouter::OpenRouterProvider;
use crate::provider::responses_client::{ResponsesBackendPolicy, ResponsesClient};
use crate::provider::trait_def::Provider;
use crate::provider::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
};
use futures::Stream;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_tracing::TracingMiddleware;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OnceCell};
use uuid::Uuid;

#[derive(Debug)]
pub enum ActiveProvider {
    OpenAi(OpenAiProvider),
    OpenRouter(OpenRouterProvider),
    ClaudeAgent(ClaudeAgentProvider),
    /// Stands in for a provider whose credential is missing or unusable, so a Session on it can still open
    /// and switch away. Its one call fails with this reason, which names the fix. The pool never
    /// holds one, so a login made later is picked up.
    Unavailable(String),
    Configured(ConfiguredProvider),
}

/// A provider for one Provider Definition: one HTTP client and the ProviderClient
/// for its Endpoint.
#[derive(Debug)]
pub struct ConfiguredProvider {
    client: ClientWithMiddleware,
    provider_client: ProviderClient,
}

#[derive(Debug)]
enum ProviderClient {
    Responses(ResponsesClient),
    Chat(ChatClient),
}

impl Provider for ConfiguredProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &crate::agent::types::CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let session_id = scope.session_id;
        match &self.provider_client {
            ProviderClient::Responses(client) => {
                client
                    .stream(&self.client, session_id, projection, settings)
                    .await
            }
            ProviderClient::Chat(client) => {
                client
                    .stream(&self.client, session_id, projection, settings)
                    .await
            }
        }
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Providers resolve in well under this even for a full network OAuth refresh
/// (which carries its own shorter internal timeout); it exists only as an
/// outer bound so one hung resolution can never wait forever.
const PROVIDER_RESOLUTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

type ProviderCell = Arc<OnceCell<Arc<ActiveProvider>>>;

/// Process-local provider instances keyed by configured provider identity.
/// Models and reasoning effort remain per-call settings. Each key's `OnceCell`
/// resolves independently, so one slow or hung build never blocks lookups for
/// an already-cached or differently-keyed provider; a failed build is not
/// cached and can be retried on the next call.
#[derive(Clone, Debug)]
pub struct ProviderPool {
    providers: Arc<Mutex<HashMap<ProviderId, ProviderCell>>>,
    auth_path: PathBuf,
    /// The startup Config: the Provider Table reaches every build; a change to it takes effect
    /// after a restart.
    config: Arc<Config>,
}

impl ProviderPool {
    pub fn new(
        provider: &str,
        root: Arc<ActiveProvider>,
        auth_path: PathBuf,
        config: &Config,
    ) -> Self {
        for (profile, definition) in config.providers.iter() {
            if definition.is_url_override() {
                let url = definition.base_url();
                tracing::warn!(
                    provider = %profile,
                    url = %url,
                    "[{profile}] url override: requests and the credential go to {url}"
                );
            }
        }
        let provider =
            ProviderId::new(provider).expect("a seeded provider name is a valid ProviderId");
        let cell = OnceCell::new();
        // `set` cannot fail on a freshly constructed cell.
        let _ = cell.set(root);
        Self {
            providers: Arc::new(Mutex::new(HashMap::from([(provider, Arc::new(cell))]))),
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
        let provider = ProviderId::new(provider)
            .map_err(|err| ProviderError::Configuration(err.to_string()))?;
        let profile = ProviderId::from_spelling(provider.as_str())
            .map_err(|err| ProviderError::Configuration(err.to_string()))?;
        if ProviderKind::resolve(&profile, &self.config.providers).is_none() {
            return Err(ProviderError::Configuration(missing_profile_hint(&profile)));
        }
        self.get_with(&provider, || {
            let profile = profile.clone();
            async move {
                // Only the provider matters in this pairing; the model is a placeholder.
                let config = Config {
                    model: crate::config::ModelId::from_legacy(
                        profile.clone(),
                        Config::default().model.model(),
                    ),
                    ..(*self.config).clone()
                };
                let store = crate::auth::load_auth_store_for(
                    self.config.providers.get(&profile),
                    &self.auth_path,
                )
                .map_err(|err| {
                    tracing::warn!(provider = %profile, error = %err, "failed to load auth store");
                    ProviderError::Credential(format!(
                        "credentials unavailable for provider {profile}"
                    ))
                })?;
                let auth = crate::auth::resolve_credentials_for_startup(
                    &config,
                    &store,
                    &self.auth_path,
                )
                .await
                .map_err(|err| {
                    tracing::warn!(provider = %profile, error = %err, "credential resolution failed");
                    match err {
                        crate::auth::AuthError::MissingCredentials(message) => {
                            ProviderError::Credential(message)
                        }
                        _ => ProviderError::Credential(format!(
                            "credentials unavailable for provider {profile}"
                        )),
                    }
                })?;
                build_provider(&config, &auth, &self.auth_path)
            }
        })
        .await
    }

    /// Like `get`, but a provider whose credential is missing or cannot be used (an expired login
    /// that does not refresh, say) becomes `Unavailable` instead of an error. Any other failure,
    /// an unreadable auth store among them, stays one. The result is never cached.
    pub async fn get_or_unavailable(
        &self,
        provider: &ProviderId,
    ) -> Result<Arc<ActiveProvider>, ProviderError> {
        match self.get(provider.as_str()).await {
            Err(ProviderError::Credential(_)) => {
                crate::auth::load_auth_store(&self.auth_path)
                    .map_err(|err| ProviderError::Credential(err.to_string()))?;
                let problem = match self
                    .credential_status(provider)
                    .readiness(provider.as_str())
                {
                    Readiness::Blocked(hint) => format!("{provider} has no credential: {hint}"),
                    Readiness::Ready | Readiness::Unchecked(_) => format!(
                        "the {provider} credential could not be used; run 'miso auth {provider}' to sign in again"
                    ),
                };
                Ok(Arc::new(ActiveProvider::Unavailable(format!(
                    "{problem}; or switch provider with /provider"
                ))))
            }
            other => other,
        }
    }

    /// Whether `provider` is a Provider Profile in the config captured at startup.
    pub(crate) fn has(&self, provider: &ProviderId) -> bool {
        ProviderKind::resolve(provider, &self.config.providers).is_some()
    }

    /// The startup Provider Table.
    pub(crate) fn table(&self) -> &ProviderTable {
        &self.config.providers
    }

    /// `provider`'s local Credential status from the auth store and the environment.
    pub(crate) fn credential_status(&self, provider: &ProviderId) -> CredentialStatus {
        let store = match crate::auth::load_auth_store(&self.auth_path) {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load auth store for provider statuses");
                Default::default()
            }
        };
        match ProviderKind::resolve(provider, &self.config.providers) {
            Some(kind) => credential_status(&kind, &self.config.providers, &store, |name| {
                std::env::var(name).ok()
            }),
            None => CredentialStatus::Missing {
                hint: missing_profile_hint(provider),
            },
        }
    }

    /// Each Provider Profile's local Credential status from the auth store and the environment.
    pub fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)> {
        self.statuses_with(|name| std::env::var(name).ok())
    }

    fn statuses_with(
        &self,
        mut get_env: impl FnMut(&str) -> Option<String>,
    ) -> Vec<(ProviderId, CredentialStatus)> {
        let store = match crate::auth::load_auth_store(&self.auth_path) {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load auth store for provider statuses");
                Default::default()
            }
        };
        let table = &self.config.providers;
        ProviderKind::all(table)
            .iter()
            .map(|kind| {
                let status = credential_status(kind, table, &store, &mut get_env);
                (kind.id(), status)
            })
            .collect()
    }

    async fn get_with<F, Fut>(
        &self,
        provider: &ProviderId,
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
                .entry(provider.clone())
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

/// Builds a provider from one Provider Definition, `token` for the credential, and the labels
/// used in logs and error text.
///
/// The HTTP client does not follow redirects: a redirect could carry a custom credential
/// header to another server, so a 3xx reply stays an API error.
pub fn build_provider_from_definition(
    definition: &ProviderDefinition,
    token: SecretValue,
    provider_label: &str,
    backend_label: &str,
) -> Result<ActiveProvider, ProviderError> {
    if token.expose_secret().trim().is_empty() {
        return Err(ProviderError::Credential(format!(
            "{provider_label} credentials must not be empty"
        )));
    }
    let client =
        build_definition_http_client(&token, definition.credential_header(), provider_label)?;
    let base_url = definition.base_url();
    let extra_headers = definition.extra_headers();
    let extra_body = definition.extra_body().clone();
    let provider_client = match definition.endpoint() {
        Endpoint::Responses => ProviderClient::Responses(
            ResponsesClient::new(ResponsesBackendPolicy {
                provider_label: provider_label.to_string(),
                backend_label: backend_label.to_string(),
                responses_url: format!("{base_url}/responses"),
                normalize_model: passthrough_model,
                default_instructions: no_default_instructions,
                request_headers: no_request_headers,
                auto_reasoning_continuity: false,
                model_not_found: None,
            })
            .with_extra_headers(extra_headers)
            .with_extra_body(extra_body),
        ),
        Endpoint::ChatCompletions {
            reasoning_field,
            stream_usage,
            ..
        } => ProviderClient::Chat(ChatClient::new(
            provider_label,
            backend_label,
            format!("{base_url}/chat/completions"),
            extra_headers,
            extra_body,
            *reasoning_field,
            *stream_usage,
        )),
    };
    Ok(ActiveProvider::Configured(ConfiguredProvider {
        client,
        provider_client,
    }))
}

fn build_definition_http_client(
    token: &SecretValue,
    credential_header: &CredentialHeader,
    provider_label: &str,
) -> Result<ClientWithMiddleware, ProviderError> {
    let token = token.expose_secret();
    let (name, value) = match credential_header {
        CredentialHeader::Bearer => (AUTHORIZATION, format!("Bearer {token}")),
        CredentialHeader::Named(name) => (name.clone(), token.to_string()),
    };
    let mut value = HeaderValue::from_str(&value).map_err(|err| {
        ProviderError::Credential(format!("invalid {provider_label} credential header: {err}"))
    })?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(name, value);
    let http_client = reqwest::Client::builder()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| {
            ProviderError::Internal(format!(
                "failed to build {provider_label} HTTP client: {err}"
            ))
        })?;
    Ok(ClientBuilder::new(http_client)
        .with(TracingMiddleware::default())
        .build())
}

fn passthrough_model(model: &str) -> String {
    model.to_string()
}

fn no_default_instructions() -> Option<String> {
    None
}

fn no_request_headers(_session_id: Uuid) -> Result<HeaderMap, ProviderError> {
    Ok(HeaderMap::new())
}

/// The error for a Provider Profile the daemon's config does not define.
pub(crate) fn missing_profile_hint(provider: &ProviderId) -> String {
    let name = provider.as_str();
    let table = if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        name.to_string()
    } else {
        format!("'{name}'")
    };
    format!(
        "provider '{provider}' is not in the daemon's config; add [providers.{table}] to miso.toml, then /restart"
    )
}

pub fn build_provider(
    config: &Config,
    auth: &ResolvedAuth,
    auth_path: &Path,
) -> Result<ActiveProvider, ProviderError> {
    let provider = config.model.provider();
    let kind = ProviderKind::resolve(&provider, &config.providers)
        .ok_or_else(|| ProviderError::Configuration(missing_profile_hint(&provider)))?;
    let ProviderKind::Http(_) = kind else {
        return match auth {
            ResolvedAuth::ClaudeCode => Ok(ActiveProvider::ClaudeAgent(ClaudeAgentProvider::new(
                config.claude_code_prompt,
            ))),
            _ => Err(ProviderError::Configuration(
                "claude-agent takes no stored credential".to_string(),
            )),
        };
    };
    let definition = config
        .providers
        .get(&provider)
        .ok_or_else(|| ProviderError::Configuration(missing_profile_hint(&provider)))?;
    match definition.kind() {
        ProviderDefinitionKind::BuiltIn { .. } => match (provider.as_str(), auth) {
            (LEGACY_OPENAI_PROVIDER, ResolvedAuth::OpenAiApiKey { key }) => {
                let provider = if definition.is_url_override() {
                    OpenAiProvider::for_api_key_with_url_override(
                        key.clone(),
                        format!("{}/responses", definition.base_url()),
                    )?
                } else {
                    OpenAiProvider::for_api_key(key.clone())?
                };
                Ok(ActiveProvider::OpenAi(provider))
            }
            (LEGACY_OPENAI_PROVIDER, ResolvedAuth::OpenAiOAuth(credentials)) => {
                if definition.is_url_override() {
                    return Err(ProviderError::Configuration(
                        "[openai] url applies only to the API key credential; remove the override or log out of OpenAI OAuth"
                            .to_string(),
                    ));
                }
                Ok(ActiveProvider::OpenAi(OpenAiProvider::for_oauth(
                    credentials.clone(),
                    auth_path.to_path_buf(),
                )?))
            }
            (LEGACY_OPENAI_PROVIDER, _) => Err(ProviderError::Configuration(
                "OpenAI credentials must be an API key or an OAuth session".to_string(),
            )),
            (OPENROUTER_PROVIDER, ResolvedAuth::OpenRouterApiKey { key }) => {
                let provider = if definition.is_url_override() {
                    OpenRouterProvider::with_url_override(
                        key.clone(),
                        format!("{}/responses", definition.base_url()),
                    )?
                } else {
                    OpenRouterProvider::new(key.clone())?
                };
                Ok(ActiveProvider::OpenRouter(provider))
            }
            (OPENROUTER_PROVIDER, _) => Err(ProviderError::Configuration(
                "OpenRouter credentials must be an API key".to_string(),
            )),
            (_, _) => Err(ProviderError::Configuration(format!(
                "unsupported Provider Profile '{provider}'"
            ))),
        },
        ProviderDefinitionKind::Configured { .. } => match auth {
            ResolvedAuth::ConfiguredToken { token } => Ok(build_provider_from_definition(
                definition,
                token.clone(),
                provider.as_str(),
                provider.as_str(),
            )?),
            _ => Err(ProviderError::Configuration(format!(
                "{provider} credentials must be a token from its configured environment variable"
            ))),
        },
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
            ActiveProvider::Configured(provider) => {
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
            ActiveProvider::Configured(provider) => provider.end_session(session_id),
            ActiveProvider::Unavailable(_) => {}
        }
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        match self {
            ActiveProvider::OpenAi(provider) => provider.model_endpoint(model).await,
            ActiveProvider::OpenRouter(provider) => provider.model_endpoint(model).await,
            ActiveProvider::ClaudeAgent(provider) => provider.model_endpoint(model).await,
            ActiveProvider::Configured(provider) => provider.model_endpoint(model).await,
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
            ActiveProvider::Configured(provider) => provider.decide(model, request).await,
            ActiveProvider::Unavailable(reason) => Err(ProviderError::Credential(reason.clone())),
        }
    }
}

#[cfg(test)]
mod credential_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unavailable_tests;
#[cfg(test)]
mod url_override_tests;
