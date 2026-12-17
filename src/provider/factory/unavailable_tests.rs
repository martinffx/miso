use super::*;
use crate::auth::SecretValue;
use crate::config::OPENAI_API_KEY_PROVIDER;
use crate::provider::openai::OpenAiProvider;

fn pool_over(auth_path: PathBuf) -> ProviderPool {
    ProviderPool::new(
        OPENAI_API_KEY_PROVIDER,
        Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("seed")).unwrap(),
        )),
        auth_path,
        &Config::default(),
    )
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
