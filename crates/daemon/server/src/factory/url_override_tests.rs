use super::*;
use crate::test_support::active_openai;
use futures::StreamExt;
use miso_core::config::{Config, ModelId, ProviderId, ProviderTable};
use miso_core::projection::PromptTurn;
use miso_core::prompt::SystemContext;
use miso_core::provider::types::StopReason;
use miso_core::types::CallSettings;
use miso_provider_http::{OAuthCredentials, ResolvedAuth, SecretValue};
use std::path::Path;
use std::sync::Arc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const RESPONSES_OK: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                            data: {\"type\":\"response.completed\",\"response\":{}}\n\n";
const OAUTH_OVERRIDE_ERROR: &str = "[openai] url applies only to the API key credential; remove the override or log out of OpenAI OAuth";

fn provider_id(name: &str) -> ProviderId {
    ProviderId::new(name).unwrap()
}

fn projection() -> PromptProjection {
    PromptProjection::new(
        SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hi".to_string(),
        }],
    )
}

fn config_with_built_in_url(profile: &str, base_url: &str) -> Config {
    let mut providers = ProviderTable::built_in();
    let id = provider_id(profile);
    providers.override_built_in_url(id.clone(), base_url);
    Config {
        model: ModelId::from_legacy(id, "gpt-6.2-sol"),
        providers,
        ..Config::default()
    }
}

fn config_from_overrides(openrouter: Option<&str>, openai: Option<&str>) -> Config {
    let mut toml = String::new();
    if let Some(url) = openrouter {
        toml.push_str(&format!("[openrouter]\nurl = \"{url}\"\n\n"));
    }
    if let Some(url) = openai {
        toml.push_str(&format!("[openai]\nurl = \"{url}\"\n\n"));
    }
    toml::from_str(&toml).unwrap()
}

fn nil_scope() -> CallScope {
    CallScope {
        session_id: Uuid::nil(),
        workspace_root: std::path::PathBuf::from("/work"),
        env: miso_core::project::ClientEnv::default(),
        purpose: miso_core::provider::types::CallPurpose::Conversation,
    }
}

async fn collect_stream(provider: &ActiveProvider, model: ModelId) -> Vec<ProviderEvent> {
    provider
        .stream(
            &nil_scope(),
            &projection(),
            &CallSettings::with_model(model),
        )
        .await
        .collect()
        .await
}

#[tokio::test]
async fn openrouter_override_posts_to_the_override_responses_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(header("authorization", "Bearer sk-openrouter"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&server)
        .await;
    let config = config_with_built_in_url("openrouter", &server.uri());
    let provider = build_provider(
        &config,
        &ResolvedAuth::OpenRouterApiKey {
            key: SecretValue::from("sk-openrouter"),
        },
        Path::new("unused"),
    )
    .unwrap();

    let events = collect_stream(&provider, config.model.clone()).await;

    assert_eq!(
        events.last(),
        Some(&ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/responses");
}

#[tokio::test]
async fn openai_api_key_override_posts_to_the_override_responses_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/responses"))
        .and(header("authorization", "Bearer sk-openai"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&server)
        .await;
    let config = config_with_built_in_url("openai", &server.uri());
    let provider = build_provider(
        &config,
        &ResolvedAuth::OpenAiApiKey {
            key: SecretValue::from("sk-openai"),
        },
        Path::new("unused"),
    )
    .unwrap();

    let events = collect_stream(&provider, config.model.clone()).await;

    assert_eq!(
        events.last(),
        Some(&ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.path(), "/responses");
}

#[test]
fn openai_oauth_with_an_override_fails_naming_openai_url() {
    let config: Config = toml::from_str(
        "model = \"openai/gpt-6.2-sol\"\n\n[openai]\nurl = \"https://proxy.example/v1\"\n",
    )
    .unwrap();
    let auth = ResolvedAuth::OpenAiOAuth(OAuthCredentials {
        access: SecretValue::from("access"),
        refresh: SecretValue::from("refresh"),
        expires: u64::MAX,
        account_id: "acct".to_string(),
    });

    let err = build_provider(&config, &auth, Path::new("auth.json")).unwrap_err();

    assert_eq!(err.to_string(), OAUTH_OVERRIDE_ERROR);
}

#[tokio::test]
async fn override_clients_do_not_follow_redirects() {
    for profile in ["openrouter", "openai"] {
        let origin = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&target)
            .await;
        let target_uri = target.uri();
        Mock::given(method("POST"))
            .and(path("/responses"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", target_uri.as_str()))
            .expect(1)
            .mount(&origin)
            .await;
        let config = config_with_built_in_url(profile, &origin.uri());
        let auth = match profile {
            "openrouter" => ResolvedAuth::OpenRouterApiKey {
                key: SecretValue::from("sk-test"),
            },
            _ => ResolvedAuth::OpenAiApiKey {
                key: SecretValue::from("sk-test"),
            },
        };
        let provider = build_provider(&config, &auth, Path::new("unused")).unwrap();

        let events = collect_stream(&provider, config.model.clone()).await;

        assert!(
            matches!(
                events.as_slice(),
                [ProviderEvent::Error(ProviderError::Api {
                    status_code: Some(302),
                    ..
                })]
            ),
            "{profile}: {events:?}"
        );
        assert!(
            target.received_requests().await.unwrap().is_empty(),
            "{profile} followed the redirect"
        );
    }
}

#[tokio::test]
async fn built_in_openai_without_override_follows_redirects() {
    let origin = MockServer::start().await;
    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RESPONSES_OK))
        .expect(1)
        .mount(&target)
        .await;
    let target_uri = target.uri();
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", target_uri.as_str()))
        .expect(1)
        .mount(&origin)
        .await;
    let provider = active_openai(
        OpenAiProvider::for_api_key_at(SecretValue::from("sk-test"), origin.uri()).unwrap(),
    );
    let model: ModelId = "openai/gpt-6.2-sol".parse().unwrap();

    let events = collect_stream(&provider, model).await;

    assert_eq!(
        events.last(),
        Some(&ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    assert_eq!(target.received_requests().await.unwrap().len(), 1);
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

fn logs_from_seeding_pool(config: &Config) -> String {
    let logs = LogWriter(Arc::new(std::sync::Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let root = Arc::new(active_openai(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    let _pool = ProviderPool::new(
        provider_id(miso_core::config::OPENAI_API_KEY_PROVIDER),
        root,
        Path::new("unused").to_path_buf(),
        config,
    );
    drop(guard);
    String::from_utf8(logs.0.lock().unwrap().clone()).unwrap()
}

#[test]
fn seeding_the_pool_warns_once_per_url_override() {
    let config = config_from_overrides(
        Some("https://openrouter-proxy.example/api/v1"),
        Some("https://openai-proxy.example/v1"),
    );

    let output = logs_from_seeding_pool(&config);
    let warnings: Vec<_> = output
        .lines()
        .filter(|line| line.contains("url override"))
        .collect();

    assert_eq!(warnings.len(), 2, "{output}");
    assert!(
        warnings.iter().any(|line| line.contains(
            "[openrouter] url override: model calls and the credential go to https://openrouter-proxy.example/api/v1"
        )),
        "{output}"
    );
    assert!(
        warnings.iter().any(|line| line.contains(
            "[openai] url override: model calls and the credential go to https://openai-proxy.example/v1"
        )),
        "{output}"
    );
}

#[test]
fn seeding_the_pool_without_overrides_logs_no_url_override_warning() {
    let output = logs_from_seeding_pool(&Config::default());

    assert!(!output.contains("url override"), "{output}");
}
