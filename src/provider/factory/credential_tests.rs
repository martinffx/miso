use super::*;
use crate::auth::SecretValue;
use crate::provider::openai::OpenAiProvider;
use std::sync::Arc;

#[tokio::test]
async fn a_configured_profile_is_built_with_a_malformed_credential_file() {
    let config: Config = toml::from_str(
        "model = \"cf/llama-1\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"PATH\"\n",
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    std::fs::write(&path, "{not-json").unwrap();
    let root = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    let pool = ProviderPool::new(crate::config::OPENAI_API_KEY_PROVIDER, root, path, &config);

    let provider = pool.get("cf").await.unwrap();

    assert!(matches!(*provider, ActiveProvider::Configured(_)));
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

/// With no `PATH` to search, `claude-agent` reports that `claude` is not found.
pub(super) fn claude_not_found() -> crate::auth::CredentialStatus {
    crate::auth::CredentialStatus::Missing {
        hint: "`claude` not found on the Daemon's PATH; install Claude Code".to_string(),
    }
}

#[test]
fn empty_token_is_a_credential_error() {
    for token in ["", "   "] {
        let err = build_provider_from_definition(
            &ProviderDefinition::built_in(
                "https://gateway.example.com/v1",
                Endpoint::Responses,
                "openai/gpt-6.2-sol".parse().unwrap(),
            ),
            SecretValue::from(token),
            "Gateway",
            "gateway",
        )
        .unwrap_err();
        assert!(
            matches!(err, ProviderError::Credential(_)),
            "{token:?}: {err:?}"
        );
    }
}
