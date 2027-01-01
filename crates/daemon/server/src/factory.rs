mod runtime;

use futures::Stream;
use miso_core::config::{
    Config, LEGACY_OPENAI_PROVIDER, OPENROUTER_PROVIDER, ProviderDefinition,
    ProviderDefinitionKind, ProviderId, ProviderKind, ProviderTable,
};
#[cfg(test)]
use miso_core::config::{CredentialHeader, Endpoint};
use miso_core::credentials::{CredentialStatus, Readiness};
use miso_core::projection::PromptProjection;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
};
use miso_core::providers::{ProviderFuture, Providers};
use miso_provider_claude::ClaudeAgentProvider;
use miso_provider_http::{ConfiguredProvider, OpenAiProvider, OpenRouterProvider, Paced};
use miso_provider_http::{ResolvedAuth, SecretValue};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use tokio::sync::OnceCell;
use uuid::Uuid;

#[derive(Debug)]
pub(crate) enum ActiveProvider {
    OpenAi(Paced<OpenAiProvider>),
    OpenRouter(Paced<OpenRouterProvider>),
    ClaudeAgent(ClaudeAgentProvider),
    /// Stands in for a provider whose credential is missing or unusable, so a Session on it can still open
    /// and switch away. Its one call fails with this reason, which names the fix. The pool never
    /// holds one, so a login made later is picked up.
    Unavailable(String),
    Configured(Paced<ConfiguredProvider>),
}

/// Providers resolve in well under this even for a full network OAuth refresh
/// (which carries its own shorter internal timeout); it exists only as an
/// outer bound so one hung resolution can never wait forever.
const PROVIDER_RESOLUTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

type ProviderCell = Arc<OnceCell<Arc<ActiveProvider>>>;

/// The config and the providers built under it, always read and replaced together so a lookup
/// sees a matching pair.
#[derive(Debug)]
struct PoolState {
    config: Arc<Config>,
    table: Arc<ProviderTable>,
    cells: HashMap<ProviderId, ProviderCell>,
}

/// Process-local provider instances keyed by configured provider identity.
/// Models and reasoning effort remain per-call settings. Each key's `OnceCell`
/// resolves independently, so one slow or hung build never blocks lookups for
/// an already-cached or differently-keyed provider; a failed build is not
/// cached and can be retried on the next call. `reload` swaps the config and drops the
/// providers whose definition changed.
#[derive(Clone, Debug)]
pub(crate) struct ProviderPool {
    state: Arc<std::sync::Mutex<PoolState>>,
    auth_path: PathBuf,
    /// The `miso` an ACP agent runs to reach the `subagent` tool.
    exe: PathBuf,
}

impl ProviderPool {
    #[cfg(test)]
    pub(crate) fn new(
        provider: ProviderId,
        root: Arc<ActiveProvider>,
        auth_path: PathBuf,
        config: &Config,
    ) -> Self {
        warn_url_overrides(config, None);
        let cell = OnceCell::new();
        // `set` cannot fail on a freshly constructed cell.
        let _ = cell.set(root);
        Self {
            state: Arc::new(std::sync::Mutex::new(PoolState {
                config: Arc::new(config.clone()),
                table: Arc::new(config.providers.clone()),
                cells: HashMap::from([(provider, Arc::new(cell))]),
            })),
            auth_path,
            exe: "miso".into(),
        }
    }

    /// A pool that resolves each provider on first use, from the startup Config.
    pub(crate) fn from_config(auth_path: PathBuf, exe: PathBuf, config: &Config) -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(PoolState {
                config: Arc::new(config.clone()),
                table: Arc::new(config.providers.clone()),
                cells: HashMap::new(),
            })),
            auth_path,
            exe,
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Swaps in a reloaded `config` and drops every cached provider whose definition changed or
    /// went away, so the next lookup builds it again from the new definition. Providers whose
    /// definition did not change stay the same instance (a Claude Process is kept). A build
    /// already running finishes outside the new cache. Returns the names whose definition
    /// changed, were added or were removed; a changed `claude_code_prompt` counts as a change
    /// to `claude-agent`.
    pub(crate) fn reload(&self, config: &Config) -> Vec<ProviderId> {
        let mut state = self.state();
        let before = &state.config.providers;
        let after = &config.providers;
        let mut changed: Vec<ProviderId> = before
            .ids()
            .filter(|id| before.get(id) != after.get(id) || before.acp(id) != after.acp(id))
            .cloned()
            .collect();
        changed.extend(
            after
                .ids()
                .filter(|id| ProviderKind::resolve(id, before).is_none())
                .cloned(),
        );
        if state.config.claude_code_prompt != config.claude_code_prompt {
            changed.push(ProviderKind::ClaudeAgent.id());
        }
        warn_url_overrides(config, Some(&state.config.providers));
        for id in &changed {
            state.cells.remove(id);
        }
        state.config = Arc::new(config.clone());
        state.table = Arc::new(config.providers.clone());
        changed
    }

    /// Resolve credentials only for an uncached provider, without a fallback.
    pub(crate) async fn get(
        &self,
        provider: &ProviderId,
    ) -> Result<Arc<ActiveProvider>, ProviderError> {
        let (cell, config) = {
            let mut state = self.state();
            match ProviderKind::resolve(provider, &state.table) {
                None => return Err(ProviderError::Configuration(missing_profile_hint(provider))),
                Some(ProviderKind::Acp(_)) => {
                    return Err(ProviderError::Configuration(format!(
                        "{provider} requires an ACP Session and cannot make native calls"
                    )));
                }
                Some(ProviderKind::Http(_) | ProviderKind::ClaudeAgent) => {}
            }
            let cell = state.cells.entry(provider.clone()).or_default().clone();
            (cell, state.config.clone())
        };
        let profile = provider.clone();
        Self::build_in(&cell, || async move {
            // Only the provider matters in this pairing; the model is a placeholder.
            let config = Config {
                model: miso_core::config::ModelId::from_legacy(
                    profile.clone(),
                    Config::default().model.model(),
                ),
                ..(*config).clone()
            };
            let auth = miso_provider_http::resolve_credentials_for_startup(
                &config,
                &self.auth_path,
            )
            .await
            .map_err(|err| {
                tracing::warn!(provider = %profile, error = %err, "credential resolution failed");
                match err {
                    miso_provider_http::AuthError::MissingCredentials(message) => {
                        ProviderError::Credential(message)
                    }
                    _ => ProviderError::Credential(format!(
                        "credentials unavailable for provider {profile}"
                    )),
                }
            })?;
            build_provider(&config, &auth, &self.auth_path)
        })
        .await
    }

    /// Like `get`, but a provider whose credential is missing or cannot be used (an expired login
    /// that does not refresh, say) becomes `Unavailable` instead of an error. Any other failure,
    /// an unreadable auth store among them, stays one. The result is never cached.
    pub(crate) async fn get_or_unavailable(
        &self,
        provider: &ProviderId,
    ) -> Result<Arc<ActiveProvider>, ProviderError> {
        match self.get(provider).await {
            Err(ProviderError::Credential(_)) => {
                miso_provider_http::load_auth_store(&self.auth_path)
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
                    "{problem}; or switch provider with /model"
                ))))
            }
            other => other,
        }
    }

    /// The Provider Table in force now.
    pub(crate) fn table(&self) -> Arc<ProviderTable> {
        self.state().table.clone()
    }

    /// `provider`'s local Credential status from the auth store and the environment.
    pub(crate) fn credential_status(&self, provider: &ProviderId) -> CredentialStatus {
        let table = self.table();
        match ProviderKind::resolve(provider, &table) {
            Some(kind) => self.status_of(&table, &kind, |name| std::env::var(name).ok()),
            None => CredentialStatus::Missing {
                hint: missing_profile_hint(provider),
            },
        }
    }

    fn status_of(
        &self,
        table: &ProviderTable,
        kind: &ProviderKind,
        get_env: impl FnMut(&str) -> Option<String>,
    ) -> CredentialStatus {
        let store = match kind {
            ProviderKind::Http(provider) => table
                .get(provider)
                .map(|definition| self.auth_store_for(definition))
                .unwrap_or_default(),
            ProviderKind::ClaudeAgent | ProviderKind::Acp(_) => Default::default(),
        };
        credential_status(kind, table, &store, get_env)
    }

    /// The auth store for `definition`, empty (and logged) when it cannot be loaded.
    fn auth_store_for(&self, definition: &ProviderDefinition) -> miso_provider_http::AuthStore {
        miso_provider_http::load_auth_store_for(definition, &self.auth_path).unwrap_or_else(|err| {
            tracing::warn!(error = %err, "failed to load auth store for provider statuses");
            Default::default()
        })
    }

    /// Each Provider Profile's local Credential status from the auth store and the environment.
    pub(crate) fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)> {
        self.statuses_with(|name| std::env::var(name).ok())
    }

    fn statuses_with(
        &self,
        mut get_env: impl FnMut(&str) -> Option<String>,
    ) -> Vec<(ProviderId, CredentialStatus)> {
        let table = self.table();
        ProviderKind::all(&table)
            .iter()
            .map(|kind| (kind.id(), self.status_of(&table, kind, &mut get_env)))
            .collect()
    }

    /// Test seam: `get` with `build` standing in for the credential lookup and the build.
    #[cfg(test)]
    pub(crate) async fn get_with<F, Fut>(
        &self,
        provider: &ProviderId,
        build: F,
    ) -> Result<Arc<ActiveProvider>, ProviderError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<ActiveProvider, ProviderError>>,
    {
        let cell = self
            .state()
            .cells
            .entry(provider.clone())
            .or_default()
            .clone();
        Self::build_in(&cell, build).await
    }

    /// Builds into `cell` unless it holds a provider already. The state lock is never held
    /// here: the (possibly slow, possibly network-bound) build runs without it, so resolving
    /// one provider never blocks a concurrent lookup of another.
    async fn build_in<F, Fut>(
        cell: &ProviderCell,
        build: F,
    ) -> Result<Arc<ActiveProvider>, ProviderError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<ActiveProvider, ProviderError>>,
    {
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

/// One Provider Profile's status from the store and env it is given, by its Provider Kind.
pub(crate) fn credential_status(
    kind: &ProviderKind,
    table: &ProviderTable,
    store: &miso_provider_http::AuthStore,
    get_env: impl FnMut(&str) -> Option<String>,
) -> CredentialStatus {
    match kind {
        ProviderKind::Acp(_) => CredentialStatus::CliManaged,
        ProviderKind::ClaudeAgent => miso_provider_claude::credential_status(get_env),
        ProviderKind::Http(provider) => {
            miso_provider_http::credential_status(provider, table, store, get_env)
        }
    }
}

impl Providers for ProviderPool {
    type Provider = Arc<ActiveProvider>;

    fn start_acp_child(
        &self,
        model: &miso_core::config::ModelId,
        workspace: &Path,
        env: &miso_core::project::ClientEnv,
        resume: Option<&miso_core::types::AcpSessionId>,
    ) -> Option<ProviderFuture<'_, Box<dyn miso_core::acp::AcpClient>>> {
        let profile = self.table().acp(&model.provider())?.clone();
        let workspace = workspace.to_owned();
        let env = env.clone();
        let model = model.model().to_owned();
        let resume = resume.cloned();
        Some(Box::pin(async move {
            use miso_provider_acp::AcpClient;
            let client = match resume {
                Some(id) => AcpClient::reopen(&profile, &workspace, &env, &model, &id).await,
                None => AcpClient::start(&profile, &workspace, &env, &model).await,
            }
            .map_err(ProviderError::Internal)?;
            Ok(Box::new(client) as Box<dyn miso_core::acp::AcpClient>)
        }))
    }

    fn get(&self, provider: ProviderId) -> ProviderFuture<'_, Self::Provider> {
        Box::pin(async move { ProviderPool::get(self, &provider).await })
    }

    fn credential_status(&self, provider: &ProviderId) -> CredentialStatus {
        ProviderPool::credential_status(self, provider)
    }

    fn statuses(&self) -> Vec<(ProviderId, CredentialStatus)> {
        ProviderPool::statuses(self)
    }
}

/// The URL overrides in `config` that are not already in `before` (unchanged ones were logged
/// when they started): each profile with the URL its requests and credential go to.
fn new_url_overrides<'a>(
    config: &'a Config,
    before: Option<&ProviderTable>,
) -> Vec<(&'a ProviderId, &'a str)> {
    config
        .providers
        .iter()
        .filter(|(profile, definition)| {
            definition.is_url_override()
                && before.and_then(|table| table.get(profile)) != Some(*definition)
        })
        .map(|(profile, definition)| (profile, definition.base_url()))
        .collect()
}

/// Logs one warning for each URL override in `config` that is new or changed since `before`.
fn warn_url_overrides(config: &Config, before: Option<&ProviderTable>) {
    for (profile, url) in new_url_overrides(config, before) {
        tracing::warn!(
            provider = %profile,
            url = %url,
            "[{profile}] url override: model calls and the credential go to {url}"
        );
    }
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
        "provider '{provider}' is not in the daemon's config; add [providers.{table}] to miso.toml, then /reload"
    )
}

/// The configured provider for one definition, as the pool holds it.
pub(crate) fn build_provider_from_definition(
    definition: &ProviderDefinition,
    token: SecretValue,
    provider_label: &str,
    backend_label: &str,
) -> Result<ActiveProvider, ProviderError> {
    ConfiguredProvider::new(definition, token, provider_label, backend_label)
        .map(|provider| ActiveProvider::Configured(Paced::new(provider)))
}

pub(crate) fn build_provider(
    config: &Config,
    auth: &ResolvedAuth,
    auth_path: &Path,
) -> Result<ActiveProvider, ProviderError> {
    let provider = config.model.provider();
    let kind = ProviderKind::resolve(&provider, &config.providers)
        .ok_or_else(|| ProviderError::Configuration(missing_profile_hint(&provider)))?;
    match kind {
        ProviderKind::Acp(_) => {
            return Err(ProviderError::Configuration(format!(
                "{provider} requires an ACP Session and cannot make native calls"
            )));
        }
        ProviderKind::ClaudeAgent => {
            return match auth {
                ResolvedAuth::ClaudeCode => Ok(ActiveProvider::ClaudeAgent(
                    ClaudeAgentProvider::new(config.claude_code_prompt),
                )),
                _ => Err(ProviderError::Configuration(
                    "claude-agent takes no stored credential".to_string(),
                )),
            };
        }
        ProviderKind::Http(_) => {}
    }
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
                Ok(ActiveProvider::OpenAi(Paced::new(provider)))
            }
            (LEGACY_OPENAI_PROVIDER, ResolvedAuth::OpenAiOAuth(credentials)) => {
                if definition.is_url_override() {
                    return Err(ProviderError::Configuration(
                        "[openai] url applies only to the API key credential; remove the override or log out of OpenAI OAuth"
                            .to_string(),
                    ));
                }
                let provider =
                    OpenAiProvider::for_oauth(credentials.clone(), auth_path.to_path_buf())?;
                Ok(ActiveProvider::OpenAi(Paced::new(provider)))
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
                Ok(ActiveProvider::OpenRouter(Paced::new(provider)))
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
        settings: &miso_core::types::CallSettings,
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
#[tokio::test]
async fn acp_readiness_and_reload_use_the_profile_without_auth_or_cli_access() {
    let config: Config = toml::from_str(
        "model = 'codex/default'\n[providers.codex]\ntype = 'acp'\ncommand = 'missing-cli'",
    )
    .unwrap();
    let id = config.model.provider();
    let dir = tempfile::tempdir().unwrap();
    let pool = ProviderPool::from_config(dir.path().to_owned(), "miso".into(), &config);
    assert_eq!(pool.credential_status(&id), CredentialStatus::CliManaged);
    assert!(
        matches!(pool.get(&id).await, Err(ProviderError::Configuration(reason)) if reason.contains("ACP"))
    );
    assert!(pool.reload(&config).is_empty());
    let updated: Config =
        toml::from_str("[providers.codex]\ntype = 'acp'\ncommand = 'missing-cli'\nargs = ['acp']")
            .unwrap();
    for next in [&updated, &Config::default(), &config] {
        assert_eq!(pool.reload(next), std::slice::from_ref(&id));
    }
}

#[cfg(test)]
mod claude_tests;
#[cfg(test)]
mod credential_tests;
#[cfg(test)]
mod loop_publishing_tests;
#[cfg(test)]
mod loop_switch_tests;
#[cfg(test)]
mod pause_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unavailable_tests;
#[cfg(test)]
mod url_override_tests;
