use crate::agent::projection::PromptProjection;
use crate::auth::ResolvedAuth;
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
    pub fn new(provider: &str, root: Arc<ActiveProvider>, auth_path: PathBuf) -> Self {
        let cell = OnceCell::new();
        // `set` cannot fail on a freshly constructed cell.
        let _ = cell.set(root);
        Self {
            providers: Arc::new(Mutex::new(HashMap::from([(
                provider.to_string(),
                Arc::new(cell),
            )]))),
            auth_path,
            claude_code_prompt: Config::default().claude_code_prompt,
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
        }
    }

    fn end_session(&self, session_id: Uuid) {
        match self {
            ActiveProvider::OpenAi(provider) => provider.end_session(session_id),
            ActiveProvider::OpenRouter(provider) => provider.end_session(session_id),
            ActiveProvider::ClaudeAgent(provider) => provider.end_session(session_id),
        }
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        match self {
            ActiveProvider::OpenAi(provider) => provider.model_endpoint(model).await,
            ActiveProvider::OpenRouter(provider) => provider.model_endpoint(model).await,
            ActiveProvider::ClaudeAgent(provider) => provider.model_endpoint(model).await,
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
        let pool = ProviderPool::new(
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
        let pool = ProviderPool::new(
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
        let pool = ProviderPool::new(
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
        let pool = ProviderPool::new(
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
        let pool = ProviderPool::new(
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
