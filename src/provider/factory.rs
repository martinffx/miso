use crate::agent::projection::PromptProjection;
use crate::auth::{Readiness, ResolvedAuth};
use crate::config::{Config, ProviderKind};
use crate::provider::claude_agent::ClaudeAgentProvider;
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
    /// Stands in for a provider whose credential is missing or unusable, so a Session on it can still open
    /// and switch away. Its one call fails with this reason, which names the fix. The pool never
    /// holds one, so a login made later is picked up.
    Unavailable(String),
}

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
    providers: Arc<Mutex<HashMap<String, ProviderCell>>>,
    auth_path: PathBuf,
    /// The `claude_code_prompt` setting, for the `claude-agent` provider the pool builds.
    claude_code_prompt: bool,
}

impl ProviderPool {
    /// A pool that resolves each provider on first use, from the auth store at `auth_path`.
    pub fn new(auth_path: PathBuf) -> Self {
        Self {
            providers: Arc::default(),
            auth_path,
            claude_code_prompt: Config::default().claude_code_prompt,
        }
    }

    /// Test constructor: a pool that already holds `root` for `provider`.
    #[cfg(test)]
    pub(crate) fn seeded(provider: &str, root: Arc<ActiveProvider>, auth_path: PathBuf) -> Self {
        let cell = Arc::new(OnceCell::new_with(Some(root)));
        Self {
            providers: Arc::new(Mutex::new(HashMap::from([(provider.to_string(), cell)]))),
            ..Self::new(auth_path)
        }
    }

    pub fn with_claude_code_prompt(self, claude_code_prompt: bool) -> Self {
        Self {
            claude_code_prompt,
            ..self
        }
    }

    /// Resolve credentials only for an uncached provider, without a fallback.
    pub async fn get(&self, provider: &str) -> Result<Arc<ActiveProvider>, ProviderError> {
        self.get_with(provider, || async {
            let kind = crate::config::ProviderKind::parse(provider)
                .map_err(|err| ProviderError::Configuration(err.to_string()))?;
            // Only the provider matters in this pairing; the model is a placeholder.
            let config = Config {
                model: crate::config::ModelId::from_legacy(kind, Config::default().model.model()),
                claude_code_prompt: self.claude_code_prompt,
                ..Config::default()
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
            ActiveProvider::Unavailable(_) => {}
        }
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        match self {
            ActiveProvider::OpenAi(provider) => provider.model_endpoint(model).await,
            ActiveProvider::OpenRouter(provider) => provider.model_endpoint(model).await,
            ActiveProvider::ClaudeAgent(provider) => provider.model_endpoint(model).await,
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
            ActiveProvider::Unavailable(reason) => Err(ProviderError::Credential(reason.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;
    use std::sync::Arc;

    #[tokio::test]
    async fn pool_shares_seeded_provider_and_lazily_resolves_alternates() {
        let config = Config::default();
        let root = Arc::new(
            build_provider(
                &Config {
                    model: crate::config::ModelId::from_legacy(
                        crate::config::ProviderKind::OpenAi,
                        "openai/gpt-6.1-sol",
                    ),
                    ..config.clone()
                },
                &ResolvedAuth::OpenAiApiKey {
                    key: SecretValue::from("root"),
                },
                Path::new("unused"),
            )
            .unwrap(),
        );
        let pool = ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            root.clone(),
            Path::new("unused").to_path_buf(),
        );
        let reused = pool
            .get_with(crate::config::OPENAI_API_KEY_PROVIDER, || async {
                panic!("seeded providers must not resolve credentials again")
            })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&root, &reused));
        let failure = pool
            .get_with(crate::config::OPENROUTER_PROVIDER, || async {
                Err(ProviderError::Credential(
                    "missing alternate credentials".into(),
                ))
            })
            .await
            .unwrap_err();
        assert_eq!(failure.to_string(), "missing alternate credentials");
        let alternate = pool
            .get_with(crate::config::OPENROUTER_PROVIDER, || async {
                build_provider(
                    &Config {
                        model: crate::config::ModelId::from_legacy(
                            crate::config::ProviderKind::OpenRouter,
                            "openai/gpt-6.1-sol",
                        ),
                        ..config
                    },
                    &ResolvedAuth::OpenRouterApiKey {
                        key: SecretValue::from("alternate"),
                    },
                    Path::new("unused"),
                )
            })
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&root, &alternate));
        assert!(Arc::ptr_eq(
            &alternate,
            &pool
                .get_with(crate::config::OPENROUTER_PROVIDER, || async {
                    panic!("cached alternate must not resolve again")
                })
                .await
                .unwrap()
        ));
    }

    #[tokio::test]
    async fn pool_resolves_oauth_lazily_through_auth_boundary_and_shares_instance() {
        use crate::auth::{AuthRecord, AuthStore};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let root = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
        ));
        let pool = ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            root.clone(),
            path.clone(),
        );
        assert!(Arc::ptr_eq(
            &root,
            &pool
                .get(crate::config::OPENAI_API_KEY_PROVIDER)
                .await
                .unwrap()
        ));
        assert!(matches!(
            pool.get(crate::config::OPENAI_OAUTH_PROVIDER).await,
            Err(ProviderError::Credential(_))
        ));
        let mut store = AuthStore::default();
        store.insert(
            crate::config::OPENAI_OAUTH_PROVIDER,
            AuthRecord::OAuth {
                access: SecretValue::from("access"),
                refresh: SecretValue::from("refresh"),
                expires: u64::MAX,
                account_id: None,
            },
        );
        store.write_to(&path).unwrap();
        assert!(matches!(
            pool.get(crate::config::OPENAI_OAUTH_PROVIDER).await,
            Err(ProviderError::Credential(_))
        ));
        store.insert(
            crate::config::OPENAI_OAUTH_PROVIDER,
            AuthRecord::OAuth {
                access: SecretValue::from("access"),
                refresh: SecretValue::from("refresh"),
                expires: u64::MAX,
                account_id: Some("acct".into()),
            },
        );
        store.write_to(&path).unwrap();
        let cloned_pool = pool.clone();
        let (first, second) = tokio::join!(
            pool.get(crate::config::OPENAI_OAUTH_PROVIDER),
            cloned_pool.get(crate::config::OPENAI_OAUTH_PROVIDER)
        );
        let (first, second) = (first.unwrap(), second.unwrap());
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&root, &first));
    }

    #[tokio::test]
    async fn pool_does_not_cache_invalid_alternate_credentials() {
        let root = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
        ));
        let pool = ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            root,
            Path::new("unused").to_path_buf(),
        );
        for _ in 0..2 {
            let result = pool
                .get_with(crate::config::OPENROUTER_PROVIDER, || async {
                    build_provider(
                        &Config {
                            model: crate::config::ModelId::from_legacy(
                                crate::config::ProviderKind::OpenRouter,
                                "openai/gpt-6.1-sol",
                            ),
                            ..Config::default()
                        },
                        &ResolvedAuth::OpenRouterApiKey {
                            key: SecretValue::from(""),
                        },
                        Path::new("unused"),
                    )
                })
                .await;
            assert!(matches!(result, Err(ProviderError::Credential(_))));
        }
    }

    #[tokio::test]
    async fn one_slow_build_does_not_block_a_different_providers_lookup() {
        let root = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
        ));
        let pool = ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            root,
            Path::new("unused").to_path_buf(),
        );

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let slow_pool = pool.clone();
        let slow_entered = entered.clone();
        let slow_release = release.clone();
        let slow = tokio::spawn(async move {
            slow_pool
                .get_with("slow", || async move {
                    slow_entered.notify_one();
                    slow_release.notified().await;
                    build_provider(
                        &Config {
                            model: crate::config::ModelId::from_legacy(
                                crate::config::ProviderKind::OpenAi,
                                "openai/gpt-6.1-sol",
                            ),
                            ..Config::default()
                        },
                        &ResolvedAuth::OpenAiApiKey {
                            key: SecretValue::from("slow"),
                        },
                        Path::new("unused"),
                    )
                })
                .await
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .expect("slow build must have started");

        // The map lock is only held for the entry lookup/insert; a concurrent
        // lookup of a DIFFERENT provider must resolve without waiting for the
        // slow one still in flight.
        let fast = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            pool.get_with("fast", || async {
                build_provider(
                    &Config {
                        model: crate::config::ModelId::from_legacy(
                            crate::config::ProviderKind::OpenAi,
                            "openai/gpt-6.1-sol",
                        ),
                        ..Config::default()
                    },
                    &ResolvedAuth::OpenAiApiKey {
                        key: SecretValue::from("fast"),
                    },
                    Path::new("unused"),
                )
            }),
        )
        .await
        .expect("fast lookup must not block on the slow one")
        .unwrap();
        assert!(matches!(*fast, ActiveProvider::OpenAi(_)));

        release.notify_one();
        let slow_result = tokio::time::timeout(std::time::Duration::from_secs(2), slow)
            .await
            .unwrap()
            .unwrap();
        assert!(slow_result.is_ok());
    }

    #[test]
    fn startup_constructs_openai_when_provider_is_openai_api_key() {
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenAi,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenAiApiKey {
            key: SecretValue::from("sk-openai"),
        };

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::OpenAi(_)));
    }

    #[test]
    fn startup_constructs_openrouter_when_provider_is_openrouter() {
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenRouter,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenRouterApiKey {
            key: SecretValue::from("sk-openrouter"),
        };

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::OpenRouter(_)));
    }

    #[test]
    fn startup_constructs_claude_agent_without_claude_or_a_credential() {
        let config = Config {
            model: "claude-agent/opus".parse().unwrap(),
            ..Config::default()
        };
        let auth = crate::auth::resolve_credentials_for_provider(
            &config,
            &crate::auth::AuthStore::default(),
            |_| None,
        )
        .unwrap();

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::ClaudeAgent(_)));
    }

    #[tokio::test]
    async fn credential_errors_are_generic_and_do_not_leak_the_auth_store_path() {
        let dir = tempfile::tempdir().unwrap();
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, "{not-json").unwrap();
        let pool = ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            Arc::new(
                build_provider(
                    &Config {
                        model: crate::config::ModelId::from_legacy(
                            crate::config::ProviderKind::OpenAi,
                            "openai/gpt-6.1-sol",
                        ),
                        ..Config::default()
                    },
                    &ResolvedAuth::OpenAiApiKey {
                        key: SecretValue::from("seed"),
                    },
                    Path::new("unused"),
                )
                .unwrap(),
            ),
            auth_path.clone(),
        );

        let err = pool
            .get(crate::config::OPENROUTER_PROVIDER)
            .await
            .unwrap_err();

        let message = err.to_string();
        assert!(
            message.contains("credentials unavailable for provider"),
            "{message}"
        );
        assert!(
            !message.contains(&auth_path.display().to_string()),
            "error must not leak the auth-store path: {message}"
        );
    }

    fn pool_over(auth_path: PathBuf) -> ProviderPool {
        ProviderPool::seeded(
            crate::config::OPENAI_API_KEY_PROVIDER,
            Arc::new(ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("seed")).unwrap(),
            )),
            auth_path,
        )
    }

    #[tokio::test]
    async fn a_missing_credential_is_unavailable_with_the_fix_and_is_never_cached() {
        let dir = tempfile::tempdir().unwrap();
        let auth_path = dir.path().join("auth.json");
        let pool = pool_over(auth_path.clone());

        let provider = pool
            .get_or_unavailable(ProviderKind::OpenRouter)
            .await
            .unwrap();

        let reason = provider
            .unavailable()
            .expect("no credential, so unavailable");
        assert!(reason.contains("miso auth openrouter"), "{reason}");
        assert!(
            !reason.contains(&auth_path.display().to_string()),
            "the fix must not leak the auth-store path: {reason}"
        );
        let mut store = crate::auth::AuthStore::default();
        store.insert(
            crate::config::OPENROUTER_PROVIDER,
            crate::auth::AuthRecord::ApiKey {
                key: SecretValue::from("sk-or"),
            },
        );
        store.write_to(&auth_path).unwrap();
        let provider = pool
            .get_or_unavailable(ProviderKind::OpenRouter)
            .await
            .unwrap();
        assert!(matches!(*provider, ActiveProvider::OpenRouter(_)));
    }

    #[tokio::test]
    async fn a_stored_login_that_cannot_be_used_is_unavailable_with_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let auth_path = dir.path().join("auth.json");
        let mut store = crate::auth::AuthStore::default();
        // Present, so its status is available, but no request can carry it: it fails where an
        // expired login's refresh does, with no network.
        store.insert(
            crate::config::OPENROUTER_PROVIDER,
            crate::auth::AuthRecord::ApiKey {
                key: SecretValue::from("not\na header"),
            },
        );
        store.write_to(&auth_path).unwrap();

        let provider = pool_over(auth_path)
            .get_or_unavailable(ProviderKind::OpenRouter)
            .await
            .unwrap();

        let reason = provider.unavailable().expect("unusable, so unavailable");
        assert!(reason.contains("miso auth openrouter"), "{reason}");
        assert!(reason.contains("/provider"), "{reason}");
    }

    #[tokio::test]
    async fn an_unreadable_auth_store_still_fails() {
        let dir = tempfile::tempdir().unwrap();
        let auth_path = dir.path().join("auth.json");
        std::fs::write(&auth_path, "{not-json").unwrap();

        let result = pool_over(auth_path)
            .get_or_unavailable(ProviderKind::OpenRouter)
            .await;

        assert!(matches!(result, Err(ProviderError::Credential(_))));
    }

    #[tokio::test]
    async fn an_unavailable_provider_fails_its_one_call_with_the_reason() {
        use futures::StreamExt;
        let provider = ActiveProvider::Unavailable("no login".into());
        let events: Vec<_> = provider
            .stream(
                &CallScope {
                    session_id: Uuid::new_v4(),
                    workspace_root: PathBuf::from("/work"),
                    env: crate::project::ClientEnv::default(),
                    purpose: crate::provider::types::CallPurpose::Conversation,
                },
                &PromptProjection::new(crate::prompt::SystemContext::from_prompt_body(""), vec![]),
                &crate::agent::types::CallSettings::default(),
            )
            .await
            .collect()
            .await;
        assert_eq!(
            events,
            [ProviderEvent::Error(ProviderError::Credential(
                "no login".into()
            ))]
        );
    }

    #[test]
    fn factory_errors_are_surfaced_before_tui_starts() {
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenAi,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenAiApiKey {
            key: SecretValue::from(String::new()),
        };

        let err = build_provider(&config, &auth, Path::new("auth.json")).unwrap_err();

        assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
    }

    #[test]
    fn startup_constructs_openai_oauth_with_resolved_auth_path() {
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenAi,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenAiOAuth(crate::auth::OAuthCredentials {
            access: SecretValue::from("access"),
            refresh: SecretValue::from("refresh"),
            expires: 42,
            account_id: "acct-123".to_string(),
        });

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::OpenAi(_)));
    }
}
