use crate::auth::ResolvedAuth;
use crate::config::Config;
use crate::provider::openai::OpenAiProvider;
use crate::provider::openrouter::OpenRouterProvider;
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent};
use futures::Stream;
use std::path::Path;
use std::pin::Pin;
use uuid::Uuid;

#[derive(Debug)]
pub enum ActiveProvider {
    OpenAi(OpenAiProvider),
    OpenRouter(OpenRouterProvider),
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
    fn stream(
        &self,
        session_id: Uuid,
        log: &[crate::agent::types::Entry],
        settings: &crate::agent::types::CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        async move {
            match self {
                ActiveProvider::OpenAi(provider) => provider.stream(session_id, log, settings).await,
                ActiveProvider::OpenRouter(provider) => {
                    provider.stream(session_id, log, settings).await
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SecretValue;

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
