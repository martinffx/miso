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
