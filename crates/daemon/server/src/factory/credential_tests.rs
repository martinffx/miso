use super::*;
use crate::test_support::active_openai;
use miso_provider_http::OpenAiProvider;
use miso_provider_http::SecretValue;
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
    let root = Arc::new(active_openai(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    let pool = ProviderPool::new(
        ProviderId::new(LEGACY_OPENAI_PROVIDER).unwrap(),
        root,
        path,
        &config,
    );

    let provider = pool.get(&ProviderId::new("cf").unwrap()).await.unwrap();

    assert!(matches!(*provider, ActiveProvider::Configured(_)));
}

#[test]
fn startup_constructs_claude_agent_without_claude_or_a_credential() {
    let config = Config {
        model: "claude-agent/opus".parse().unwrap(),
        ..Config::default()
    };
    let auth = miso_provider_http::resolve_credentials_for_provider(
        &config,
        &miso_provider_http::AuthStore::default(),
        |_| None,
    )
    .unwrap();

    let provider = build_provider(&config, &auth, Path::new("auth.json")).unwrap();

    assert!(matches!(provider, ActiveProvider::ClaudeAgent(_)));
}

/// With no `PATH` to search, `claude-agent` reports that `claude` is not found.
pub(super) fn claude_not_found() -> miso_core::credentials::CredentialStatus {
    miso_core::credentials::CredentialStatus::Missing {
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

#[derive(Clone)]
struct LogWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_configured_profiles_status_does_not_read_a_malformed_credential_file() {
    let variable = format!("MISO_TEST_UNSET_{}", Uuid::new_v4().simple());
    let config: Config = toml::from_str(&format!(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"{variable}\"\n"
    ))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    std::fs::write(&path, "{not-json").unwrap();
    let root = Arc::new(active_openai(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    let pool = ProviderPool::new(
        ProviderId::new(miso_core::config::LEGACY_OPENAI_PROVIDER).unwrap(),
        root,
        path,
        &config,
    );

    let logs = LogWriter(Arc::new(std::sync::Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let status = pool.credential_status(&ProviderId::new("cf").unwrap());
    drop(guard);
    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();

    assert_eq!(
        status,
        miso_core::credentials::CredentialStatus::Missing {
            hint: format!("cf credentials not found; set {variable}")
        }
    );
    assert!(!output.contains("failed to load auth store"), "{output}");
}
