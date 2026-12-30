//! A provider whose credential is missing opens as `Unavailable` instead of failing.

use super::*;
use crate::test_support::active_openai;
use miso_provider_http::SecretValue;
use std::sync::Arc;

fn provider_id(name: &str) -> ProviderId {
    ProviderId::new(name).unwrap()
}

fn seeded_pool(auth_path: PathBuf) -> ProviderPool {
    ProviderPool::new(
        miso_core::config::ProviderId::new(miso_core::config::OPENAI_API_KEY_PROVIDER).unwrap(),
        Arc::new(active_openai(
            OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
        )),
        auth_path,
        &Config::default(),
    )
}

#[tokio::test]
async fn a_missing_credential_is_unavailable_with_the_fix_and_is_never_cached() {
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    let pool = seeded_pool(auth_path.clone());

    let provider = pool
        .get_or_unavailable(&provider_id("openrouter"))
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
    let mut store = miso_provider_http::AuthStore::default();
    store.insert(
        miso_core::config::OPENROUTER_PROVIDER,
        miso_provider_http::AuthRecord::ApiKey {
            key: SecretValue::from("sk-or"),
        },
    );
    store.write_to(&auth_path).unwrap();
    let provider = pool
        .get_or_unavailable(&provider_id("openrouter"))
        .await
        .unwrap();
    assert!(matches!(*provider, ActiveProvider::OpenRouter(_)));
}

#[tokio::test]
async fn an_unreadable_auth_store_still_fails() {
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    std::fs::write(&auth_path, "{not-json").unwrap();

    let result = seeded_pool(auth_path)
        .get_or_unavailable(&provider_id("openrouter"))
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
                env: miso_core::project::ClientEnv::default(),
                purpose: miso_core::provider::types::CallPurpose::Conversation,
            },
            &PromptProjection::new(
                miso_core::prompt::SystemContext::from_prompt_body(""),
                vec![],
            ),
            &miso_core::types::CallSettings::default(),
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

#[tokio::test]
async fn a_stored_login_that_cannot_be_used_is_unavailable_with_the_fix() {
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    let mut store = miso_provider_http::AuthStore::default();
    // Present, so its status is available, but no request can carry it: it fails where an
    // expired login's refresh does, with no network.
    store.insert(
        miso_core::config::OPENROUTER_PROVIDER,
        miso_provider_http::AuthRecord::ApiKey {
            key: SecretValue::from("not\na header"),
        },
    );
    store.write_to(&auth_path).unwrap();

    let provider = seeded_pool(auth_path)
        .get_or_unavailable(&provider_id("openrouter"))
        .await
        .unwrap();

    let reason = provider.unavailable().expect("unusable, so unavailable");
    assert!(reason.contains("miso auth openrouter"), "{reason}");
    assert!(reason.contains("/model"), "{reason}");
}
