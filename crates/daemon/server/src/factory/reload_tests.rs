//! `ProviderPool::reload`: a changed definition is built again, an unchanged one is kept.

use super::*;
use crate::test_support::active_openai;
use futures::StreamExt;
use miso_core::config::{
    Endpoint, LEGACY_OPENAI_PROVIDER, ModelId, OPENROUTER_PROVIDER, ProviderDefinition,
};
use miso_core::projection::PromptTurn;
use miso_core::prompt::SystemContext;
use miso_core::types::CallSettings;
use miso_provider_http::{AuthRecord, AuthStore, SecretValue};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const REPLY: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                     data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

fn id(name: &str) -> ProviderId {
    ProviderId::new(name).unwrap()
}

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(REPLY),
        )
        .mount(&server)
        .await;
    server
}

/// A Config whose `[openrouter] url` is `url`.
fn openrouter_at(url: &str) -> Config {
    let mut providers = ProviderTable::built_in();
    providers.override_built_in_url(id(OPENROUTER_PROVIDER), url);
    Config {
        providers,
        ..Config::default()
    }
}

/// A pool over `config` and an auth store holding an OpenRouter key.
fn pool_with_key(dir: &tempfile::TempDir, config: &Config) -> ProviderPool {
    let auth_path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(
        OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: SecretValue::from("sk-or"),
        },
    );
    store.write_to(&auth_path).unwrap();
    let root = Arc::new(active_openai(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    ProviderPool::new(id(LEGACY_OPENAI_PROVIDER), root, auth_path, config)
}

async fn call(provider: &ActiveProvider) {
    let projection = PromptProjection::new(
        SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hi".into(),
        }],
    );
    let model = ModelId::from_legacy(id(OPENROUTER_PROVIDER), "z-ai/glm");
    let _: Vec<_> = provider
        .stream(
            &CallScope {
                session_id: Uuid::nil(),
                workspace_root: PathBuf::from("/work"),
                env: miso_core::project::ClientEnv::default(),
                purpose: miso_core::provider::types::CallPurpose::Conversation,
            },
            &projection,
            &CallSettings::with_model(model),
        )
        .await
        .collect()
        .await;
}

#[tokio::test]
async fn a_changed_definition_is_built_again_and_calls_the_new_url() {
    let (old, new) = (server().await, server().await);
    let dir = tempfile::tempdir().unwrap();
    let pool = pool_with_key(&dir, &openrouter_at(&old.uri()));
    let before = pool.get(&id(OPENROUTER_PROVIDER)).await.unwrap();

    let changed = pool.reload(&openrouter_at(&new.uri()));

    assert_eq!(changed, [id(OPENROUTER_PROVIDER)]);
    let after = pool.get(&id(OPENROUTER_PROVIDER)).await.unwrap();
    assert!(!Arc::ptr_eq(&before, &after));
    call(&after).await;
    assert_eq!(new.received_requests().await.unwrap().len(), 1);
    assert!(old.received_requests().await.unwrap().is_empty());
    // The provider a session already holds keeps calling where it started.
    call(&before).await;
    assert_eq!(old.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_unchanged_definition_stays_the_same_instance() {
    let server = server().await;
    let dir = tempfile::tempdir().unwrap();
    let pool = pool_with_key(&dir, &openrouter_at(&server.uri()));
    let before = pool.get(&id(OPENROUTER_PROVIDER)).await.unwrap();
    assert!(pool.get(&id(LEGACY_OPENAI_PROVIDER)).await.is_ok());

    // Only `[openai] url` changes.
    let mut next = openrouter_at(&server.uri());
    next.providers
        .override_built_in_url(id(LEGACY_OPENAI_PROVIDER), "http://127.0.0.1:1/v1");
    let changed = pool.reload(&next);

    assert_eq!(changed, [id(LEGACY_OPENAI_PROVIDER)]);
    let after = pool.get(&id(OPENROUTER_PROVIDER)).await.unwrap();
    assert!(Arc::ptr_eq(&before, &after));
    assert!(pool.reload(&next).is_empty());
    // The changed provider's seeded instance is gone: it is built from the new definition, and
    // there is no credential for that here.
    assert!(matches!(
        pool.get(&id(LEGACY_OPENAI_PROVIDER)).await,
        Err(ProviderError::Credential(_))
    ));
}

#[tokio::test]
async fn a_removed_profile_is_an_error_and_an_added_one_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let mut with_cf = Config::default();
    with_cf.providers.with_definition(
        id("cf"),
        ProviderDefinition::configured(
            "https://gateway.example/v1",
            Endpoint::Responses,
            "CF_TOKEN",
        ),
    );
    let pool = pool_with_key(&dir, &Config::default());
    assert!(matches!(
        pool.get(&id("cf")).await,
        Err(ProviderError::Configuration(_))
    ));

    assert_eq!(pool.reload(&with_cf), [id("cf")]);
    assert!(pool.table().get(&id("cf")).is_some());
    assert!(!matches!(
        pool.get(&id("cf")).await,
        Err(ProviderError::Configuration(_))
    ));

    assert_eq!(pool.reload(&Config::default()), [id("cf")]);
    assert!(matches!(
        pool.get(&id("cf")).await,
        Err(ProviderError::Configuration(_))
    ));
}

#[test]
fn a_changed_claude_code_prompt_counts_as_a_change_to_claude_agent() {
    let dir = tempfile::tempdir().unwrap();
    let pool = pool_with_key(&dir, &Config::default());
    let off = Config {
        claude_code_prompt: !Config::default().claude_code_prompt,
        ..Config::default()
    };

    assert_eq!(pool.reload(&off), [id("claude-agent")]);
    assert!(pool.reload(&off).is_empty());
}

#[test]
fn a_reload_warns_only_for_url_overrides_that_are_new_or_changed() {
    let first = openrouter_at("https://first.example/v1");
    let second = openrouter_at("https://second.example/v1");
    let name = |config: &Config, before: Option<&ProviderTable>| {
        new_url_overrides(config, before)
            .into_iter()
            .map(|(profile, url)| format!("{profile} {url}"))
            .collect::<Vec<_>>()
    };

    // At startup every override is new.
    assert_eq!(name(&first, None), ["openrouter https://first.example/v1"]);
    // A reload that leaves it alone says nothing; one that edits it says so once.
    assert!(name(&first, Some(&first.providers)).is_empty());
    assert_eq!(
        name(&second, Some(&first.providers)),
        ["openrouter https://second.example/v1"]
    );
    // An override removed is not warned about.
    assert!(name(&Config::default(), Some(&first.providers)).is_empty());
}
