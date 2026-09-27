use crate::agent::projection::PromptProjection;
use crate::auth::ResolvedAuth;
use crate::config::Config;
use crate::provider::openai::OpenAiProvider;
use crate::provider::openrouter::OpenRouterProvider;
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent};
use futures::Stream;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Debug)]
pub enum ActiveProvider {
    OpenAi(OpenAiProvider),
    OpenRouter(OpenRouterProvider),
}

/// Process-local provider instances keyed by configured provider identity.
/// Models and reasoning effort remain per-call settings.
#[derive(Clone, Debug)]
pub struct ProviderPool {
    providers: Arc<Mutex<HashMap<String, Arc<ActiveProvider>>>>,
    auth_path: PathBuf,
}

impl ProviderPool {
    pub fn new(provider: &str, root: Arc<ActiveProvider>, auth_path: PathBuf) -> Self {
        Self {
            providers: Arc::new(Mutex::new(HashMap::from([(provider.to_string(), root)]))),
            auth_path,
        }
    }

    /// Resolve credentials only for an uncached provider, without a fallback.
    pub async fn get(&self, provider: &str) -> Result<Arc<ActiveProvider>, ProviderError> {
        self.get_with(provider, || async {
            let config = Config {
                provider: provider.to_string(),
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
        // ponytail: serialize rare provider initialization, never inference streams.
        let mut providers = self.providers.lock().await;
        if let Some(existing) = providers.get(provider) {
            return Ok(existing.clone());
        }
        let instance = Arc::new(build().await?);
        providers.insert(provider.to_string(), instance.clone());
        Ok(instance)
    }
}

pub fn build_provider(
    config: &Config,
    auth: &ResolvedAuth,
    auth_path: &Path,
) -> Result<ActiveProvider, ProviderError> {
    match (config.provider.as_str(), auth) {
        (crate::config::OPENAI_API_KEY_PROVIDER, ResolvedAuth::OpenAiApiKey { key }) => Ok(
            ActiveProvider::OpenAi(OpenAiProvider::for_api_key(key.clone())?),
        ),
        (
            crate::config::OPENAI_OAUTH_PROVIDER,
            ResolvedAuth::OpenAiOAuth {
                access,
                refresh,
                expires,
                account_id,
            },
        ) => Ok(ActiveProvider::OpenAi(OpenAiProvider::for_oauth(
            access.clone(),
            refresh.clone(),
            *expires,
            account_id.clone(),
            auth_path.to_path_buf(),
        )?)),
        (crate::config::OPENROUTER_PROVIDER, ResolvedAuth::OpenRouterApiKey { key }) => Ok(
            ActiveProvider::OpenRouter(OpenRouterProvider::new(key.clone())?),
        ),
        (crate::config::OPENROUTER_PROVIDER, _) => Err(ProviderError::Configuration(
            "OpenRouter credentials must be an API key".to_string(),
        )),
        (provider, _) => Err(ProviderError::Configuration(format!(
            "unsupported provider '{provider}'"
        ))),
    }
}

impl Provider for ActiveProvider {
    async fn stream(
        &self,
        session_id: Uuid,
        projection: &PromptProjection,
        settings: &crate::agent::types::CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        match self {
            ActiveProvider::OpenAi(provider) => {
                provider.stream(session_id, projection, settings).await
            }
            ActiveProvider::OpenRouter(provider) => {
                provider.stream(session_id, projection, settings).await
            }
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
                    provider: crate::config::OPENAI_API_KEY_PROVIDER.into(),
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
                        provider: crate::config::OPENROUTER_PROVIDER.into(),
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
                            provider: crate::config::OPENROUTER_PROVIDER.into(),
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

    #[test]
    fn startup_constructs_openai_when_provider_is_openai_api_key() {
        let config = Config {
            provider: crate::config::OPENAI_API_KEY_PROVIDER.to_string(),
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
            provider: crate::config::OPENROUTER_PROVIDER.to_string(),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenRouterApiKey {
            key: SecretValue::from("sk-openrouter"),
        };

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::OpenRouter(_)));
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
                        provider: crate::config::OPENAI_API_KEY_PROVIDER.into(),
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
            provider: crate::config::OPENAI_API_KEY_PROVIDER.to_string(),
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
            provider: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            ..Config::default()
        };
        let auth = ResolvedAuth::OpenAiOAuth {
            access: SecretValue::from("access"),
            refresh: SecretValue::from("refresh"),
            expires: 42,
            account_id: "acct-123".to_string(),
        };

        let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

        assert!(matches!(provider, ActiveProvider::OpenAi(_)));
    }
}
