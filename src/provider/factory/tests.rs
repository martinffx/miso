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
        &Config::default(),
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
        &Config::default(),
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
        &Config::default(),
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
        &Config::default(),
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
        &Config::default(),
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

fn seeded_pool(auth_path: std::path::PathBuf) -> ProviderPool {
    seeded_pool_with(auth_path, &Config::default())
}

fn seeded_pool_with(auth_path: std::path::PathBuf, config: &Config) -> ProviderPool {
    let root = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(SecretValue::from("root")).unwrap(),
    ));
    ProviderPool::new(
        crate::config::OPENAI_API_KEY_PROVIDER,
        root,
        auth_path,
        config,
    )
}

fn cloudflare_config() -> Config {
    toml::from_str("[cloudflare]\nurl = \"https://gateway.example.com/v1/acct/gw\"\n").unwrap()
}

const CLAUDE_HINT: &str = "`claude` not found on the Daemon's PATH; install Claude Code";
const CF_TOKEN_HINT: &str =
    "Cloudflare credentials not found; run 'miso auth cloudflare' or set CLOUDFLARE_API_TOKEN";
const CF_URL_HINT: &str = "set [cloudflare] url in miso.toml, then /restart";

#[test]
fn statuses_report_available_when_a_credential_is_present() {
    use crate::auth::{AuthRecord, AuthStore, CredentialStatus};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(
        crate::config::OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: SecretValue::from("or-key"),
        },
    );
    store.write_to(&path).unwrap();

    let statuses = seeded_pool_with(path, &cloudflare_config()).statuses_with(|name| {
        matches!(name, "OPENAI_API_KEY" | "CLOUDFLARE_API_TOKEN").then(|| "env-token".to_string())
    });

    assert_eq!(
        statuses,
        vec![
            (ProviderKind::OpenAi, CredentialStatus::Available),
            (ProviderKind::OpenRouter, CredentialStatus::Available),
            (
                ProviderKind::ClaudeAgent,
                CredentialStatus::Missing {
                    hint: CLAUDE_HINT.to_string()
                }
            ),
            (ProviderKind::Cloudflare, CredentialStatus::Available),
        ]
    );
}

#[test]
fn statuses_report_todays_hints_when_credentials_are_absent() {
    use crate::auth::CredentialStatus;
    let dir = tempfile::tempdir().unwrap();

    let statuses = seeded_pool(dir.path().join("missing.json")).statuses_with(|_| None);

    assert_eq!(
        statuses,
        vec![
            (
                ProviderKind::OpenAi,
                CredentialStatus::Missing {
                    hint: "OpenAI credentials not found; run 'miso auth openai' or set OPENAI_API_KEY"
                        .to_string()
                }
            ),
            (
                ProviderKind::OpenRouter,
                CredentialStatus::Missing {
                    hint: "OpenRouter credentials not found; run 'miso auth openrouter' or set OPENROUTER_API_KEY"
                        .to_string()
                }
            ),
            (
                ProviderKind::ClaudeAgent,
                CredentialStatus::Missing {
                    hint: CLAUDE_HINT.to_string()
                }
            ),
            (
                ProviderKind::Cloudflare,
                CredentialStatus::Missing {
                    hint: format!("{CF_TOKEN_HINT}; {CF_URL_HINT}")
                }
            ),
        ]
    );
}

#[test]
fn cloudflare_status_reports_only_the_missing_token_when_the_url_is_configured() {
    use crate::auth::CredentialStatus;
    let dir = tempfile::tempdir().unwrap();

    let statuses = seeded_pool_with(dir.path().join("missing.json"), &cloudflare_config())
        .statuses_with(|_| None);

    assert_eq!(
        statuses.last().unwrap(),
        &(
            ProviderKind::Cloudflare,
            CredentialStatus::Missing {
                hint: CF_TOKEN_HINT.to_string()
            }
        )
    );
}

#[test]
fn cloudflare_status_reports_only_the_missing_url_when_the_token_is_present() {
    use crate::auth::CredentialStatus;
    let dir = tempfile::tempdir().unwrap();

    let statuses = seeded_pool(dir.path().join("missing.json"))
        .statuses_with(|name| (name == "CLOUDFLARE_API_TOKEN").then(|| "env-token".to_string()));

    assert_eq!(
        statuses.last().unwrap(),
        &(
            ProviderKind::Cloudflare,
            CredentialStatus::Missing {
                hint: CF_URL_HINT.to_string()
            }
        )
    );
}

fn cloudflare_token() -> ResolvedAuth {
    ResolvedAuth::CloudflareToken {
        token: SecretValue::from("cf-token"),
    }
}

fn cloudflare_model_config(config: Config) -> Config {
    Config {
        model: "cloudflare/moonshotai/kimi-k3".parse().unwrap(),
        ..config
    }
}

#[test]
fn building_cloudflare_without_a_url_is_a_configuration_error() {
    let err = build_provider(
        &cloudflare_model_config(Config::default()),
        &cloudflare_token(),
        Path::new("unused"),
    )
    .unwrap_err();

    assert!(matches!(&err, ProviderError::Configuration(_)), "{err:?}");
    assert_eq!(err.to_string(), "set [cloudflare] url in miso.toml");
}

#[test]
fn building_cloudflare_with_a_url_yields_the_cloudflare_provider() {
    let provider = build_provider(
        &cloudflare_model_config(cloudflare_config()),
        &cloudflare_token(),
        Path::new("unused"),
    )
    .unwrap();

    assert!(matches!(provider, ActiveProvider::Cloudflare(_)));
}

fn cloudflare_token_store(path: &Path) {
    use crate::auth::{AuthRecord, AuthStore};
    let mut store = AuthStore::default();
    store.insert(
        crate::config::CLOUDFLARE_PROVIDER,
        AuthRecord::ApiKey {
            key: SecretValue::from("cf-token"),
        },
    );
    store.write_to(path).unwrap();
}

#[tokio::test]
async fn get_builds_cloudflare_from_the_captured_configs_url() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    cloudflare_token_store(&path);

    let provider = seeded_pool_with(path, &cloudflare_config())
        .get(crate::config::CLOUDFLARE_PROVIDER)
        .await
        .unwrap();

    assert!(matches!(*provider, ActiveProvider::Cloudflare(_)));
}

#[tokio::test]
async fn get_fails_with_a_configuration_error_when_the_captured_config_has_no_url() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    cloudflare_token_store(&path);

    let err = seeded_pool(path)
        .get(crate::config::CLOUDFLARE_PROVIDER)
        .await
        .unwrap_err();

    assert!(matches!(&err, ProviderError::Configuration(_)), "{err:?}");
}

#[test]
fn statuses_fall_back_to_the_empty_store_when_the_auth_store_is_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    std::fs::write(&path, "{not-json").unwrap();

    let statuses = seeded_pool(path).statuses_with(|_| None);

    assert_eq!(statuses.len(), ProviderKind::ALL.len());
    assert!(
        statuses
            .iter()
            .all(|(_, status)| matches!(status, crate::auth::CredentialStatus::Missing { .. }))
    );
}

#[tokio::test]
async fn get_builds_an_uncached_provider_from_the_pools_auth_path() {
    use crate::auth::{AuthRecord, AuthStore};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(
        crate::config::OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: SecretValue::from("or-key"),
        },
    );
    store.write_to(&path).unwrap();

    let provider = seeded_pool(path)
        .get(crate::config::OPENROUTER_PROVIDER)
        .await
        .unwrap();

    assert!(matches!(*provider, ActiveProvider::OpenRouter(_)));
}

#[tokio::test]
async fn a_missing_credential_is_unavailable_with_the_fix_and_is_never_cached() {
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    let pool = seeded_pool(auth_path.clone());

    let provider = pool
        .get_or_unavailable(ProviderKind::OpenRouter)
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
    let mut store = crate::auth::AuthStore::default();
    store.insert(
        crate::config::OPENROUTER_PROVIDER,
        crate::auth::AuthRecord::ApiKey {
            key: SecretValue::from("sk-or"),
        },
    );
    store.write_to(&auth_path).unwrap();
    let provider = pool
        .get_or_unavailable(ProviderKind::OpenRouter)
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
        .get_or_unavailable(ProviderKind::OpenRouter)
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
                env: crate::project::ClientEnv::default(),
                purpose: crate::provider::types::CallPurpose::Conversation,
            },
            &PromptProjection::new(crate::prompt::SystemContext::from_prompt_body(""), vec![]),
            &crate::agent::types::CallSettings::default(),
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

    let provider = seeded_pool(auth_path)
        .get_or_unavailable(ProviderKind::OpenRouter)
        .await
        .unwrap();

    let reason = provider.unavailable().expect("unusable, so unavailable");
    assert!(reason.contains("miso auth openrouter"), "{reason}");
    assert!(reason.contains("/provider"), "{reason}");
}
