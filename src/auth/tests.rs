use super::*;
use crate::config::{ProviderKind, ProviderTable};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;

mod configured;

fn secret(value: &str) -> SecretValue {
    SecretValue::from(value)
}

fn profile(name: &str) -> ProviderId {
    ProviderId::new(name).unwrap()
}

fn built_in(name: &str) -> (ProviderId, ProviderDefinition) {
    let provider = profile(name);
    let definition = ProviderTable::built_in().get(&provider).unwrap().clone();
    (provider, definition)
}

fn status(
    name: &str,
    store: &AuthStore,
    env: impl FnMut(&str) -> Option<String>,
) -> CredentialStatus {
    let (provider, _) = built_in(name);
    credential_status(
        &ProviderKind::Http(provider),
        &ProviderTable::built_in(),
        store,
        env,
    )
}

fn resolve(
    name: &str,
    store: &AuthStore,
    env: impl FnMut(&str) -> Option<String>,
) -> Result<ResolvedAuth, AuthError> {
    let (provider, definition) = built_in(name);
    resolve_credentials_for_definition(&provider, &definition, store, env)
}

#[test]
fn auth_store_decodes_valid_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    fs::write(
        &path,
        r#"{
  "openai_oauth": {
"type": "oauth",
"access": "access-token",
"refresh": "refresh-token",
"expires": 42,
"account_id": "acct-123"
  },
  "openrouter": {
"type": "api_key",
"key": "sk-or-123"
  }
}"#,
    )
    .unwrap();

    let store = AuthStore::load_from(&path).unwrap();

    assert_eq!(
        store.records.get(OPENAI_OAUTH_PROVIDER),
        Some(&AuthRecord::OAuth {
            access: secret("access-token"),
            refresh: secret("refresh-token"),
            expires: 42,
            account_id: Some("acct-123".to_string()),
        })
    );
    assert_eq!(
        store.records.get(OPENROUTER_PROVIDER),
        Some(&AuthRecord::ApiKey {
            key: secret("sk-or-123"),
        })
    );
}

#[test]
fn missing_auth_store_reads_as_empty_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    let store = AuthStore::load_from(&path).unwrap();

    assert!(store.records.is_empty());
}

#[test]
fn invalid_auth_store_json_returns_parse_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    fs::write(&path, "{not-json").unwrap();

    let err = AuthStore::load_from(&path).unwrap_err();

    assert!(matches!(err, AuthError::Parse(_, _)));
}

#[test]
fn auth_store_write_uses_0600_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.records.insert(
        OPENROUTER_PROVIDER.to_string(),
        AuthRecord::ApiKey {
            key: secret("sk-or-123"),
        },
    );

    store.write_to(&path).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn auth_store_rewrite_repairs_existing_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    fs::write(&path, "{}\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    let mut store = AuthStore::default();
    store.records.insert(
        OPENROUTER_PROVIDER.to_string(),
        AuthRecord::ApiKey {
            key: secret("sk-or-123"),
        },
    );

    store.write_to(&path).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn auth_store_load_repairs_existing_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    fs::write(&path, "{}\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let _store = AuthStore::load_from(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;

        assert_eq!(mode, 0o600);
    }
}

#[test]
fn load_auth_store_migrates_legacy_openai_oauth_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    fs::write(
        &path,
        r#"{
  "openai": {
"type": "oauth",
"access": "access-token",
"refresh": "refresh-token",
"expires": 42,
"account_id": "acct-123"
  }
}"#,
    )
    .unwrap();

    let store = load_auth_store(&path).unwrap();

    assert!(matches!(
        store.get(OPENAI_OAUTH_PROVIDER),
        Some(AuthRecord::OAuth { .. })
    ));
    let contents = fs::read_to_string(&path).unwrap();
    assert!(contents.contains("\"openai_oauth\""));
    assert!(contents.contains("\"openai\""));
}

#[test]
fn openai_api_key_env_resolves_when_no_oauth_record_is_stored() {
    let config = crate::config::Config {
        model: crate::config::ModelId::from_legacy(profile("openai"), "openai/gpt-6.1-sol"),
        ..crate::config::Config::default()
    };

    let resolved = resolve_credentials_for_provider(&config, &AuthStore::default(), |key| {
        (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string())
    })
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenAiApiKey {
            key: secret("env-openai-key")
        }
    );
}

#[test]
fn openrouter_api_key_env_wins_over_stored_api_key() {
    let mut store = AuthStore::default();
    store.insert(
        OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: secret("stored-openrouter-key"),
        },
    );

    let config = crate::config::Config {
        model: crate::config::ModelId::from_legacy(profile("openrouter"), "openai/gpt-6.1-sol"),
        ..crate::config::Config::default()
    };
    let resolved = resolve_credentials_for_provider(&config, &store, |key| {
        (key == OPENROUTER_API_KEY_ENV).then(|| "env-openrouter-key".to_string())
    })
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenRouterApiKey {
            key: secret("env-openrouter-key")
        }
    );
}

#[test]
fn openai_oauth_record_is_preferred_over_env_api_key() {
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("access"),
            refresh: secret("refresh"),
            expires: 1_000,
            account_id: Some("acct-1".to_string()),
        },
    );
    let config = crate::config::Config::on_openai();

    let resolved = resolve_credentials_for_provider(&config, &store, |key| {
        (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string())
    })
    .unwrap();

    assert!(matches!(resolved, ResolvedAuth::OpenAiOAuth(_)));
}

#[test]
fn missing_openai_credentials_produce_setup_instructions() {
    let config = crate::config::Config::on_openai();

    let err =
        resolve_credentials_for_provider(&config, &AuthStore::default(), |_| None).unwrap_err();

    assert_eq!(
        err.to_string(),
        "OpenAI credentials not found; run 'miso auth openai' or set OPENAI_API_KEY"
    );
}

#[test]
fn legacy_oauth_record_missing_account_id_requires_reauth() {
    // A record stored before `chatgpt_account_id` was tracked loads fine
    // (auth.json's shape is untouched), but parsing it into the credential
    // bundle used to build a provider fails with a typed "needs re-auth"
    // error rather than silently omitting the header downstream.
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("access"),
            refresh: secret("refresh"),
            expires: u64::MAX,
            account_id: None,
        },
    );
    let config = crate::config::Config::on_openai();

    let err = resolve_credentials_for_provider(&config, &store, |_| None).unwrap_err();

    assert_eq!(
        err.to_string(),
        "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
    );
}

#[test]
fn missing_openrouter_credentials_produce_setup_instructions() {
    let config = crate::config::Config {
        model: crate::config::ModelId::from_legacy(profile("openrouter"), "openai/gpt-6.1-sol"),
        ..crate::config::Config::default()
    };
    let err =
        resolve_credentials_for_provider(&config, &AuthStore::default(), |_| None).unwrap_err();

    assert_eq!(
        err.to_string(),
        "OpenRouter credentials not found; run 'miso auth openrouter' or set OPENROUTER_API_KEY"
    );
}

#[test]
fn store_openrouter_api_key_writes_expected_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    store_openrouter_api_key(&path, "sk-or-123".to_string()).unwrap();

    let store = AuthStore::load_from(&path).unwrap();
    assert_eq!(
        store.get(OPENROUTER_PROVIDER),
        Some(&AuthRecord::ApiKey {
            key: secret("sk-or-123"),
        })
    );
}

#[test]
fn store_openrouter_api_key_rejects_blank_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    let err = store_openrouter_api_key(&path, "   ".to_string()).unwrap_err();

    assert_eq!(err.to_string(), "OpenRouter API key must not be empty");
}

#[test]
fn store_openai_oauth_record_writes_expected_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    store_openai_oauth_record(
        &path,
        "access-token".to_string(),
        "refresh-token".to_string(),
        123,
        Some("acct-123".to_string()),
    )
    .unwrap();

    let store = AuthStore::load_from(&path).unwrap();
    assert_eq!(
        store.get(OPENAI_OAUTH_PROVIDER),
        Some(&AuthRecord::OAuth {
            access: secret("access-token"),
            refresh: secret("refresh-token"),
            expires: 123,
            account_id: Some("acct-123".to_string()),
        })
    );
}

#[test]
fn auth_store_path_requires_data_dir_resolution() {
    let err = auth_store_path_from(None).unwrap_err();

    assert!(err.to_string().contains("data directory"));
}

#[test]
fn auth_store_write_replaces_the_file_whole_and_keeps_it_private() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("miso");
    let path = data.join("auth.json");
    store_openrouter_api_key(&path, "first".to_string()).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&data), 0o700);
    assert_eq!(mode(&path), 0o600);
    // A reader that opened the file before the write still sees the old contents whole.
    let mut before = fs::File::open(&path).unwrap();
    let inode = fs::metadata(&path).unwrap().ino();

    store_openrouter_api_key(&path, "second".to_string()).unwrap();

    let mut held = String::new();
    io::Read::read_to_string(&mut before, &mut held).unwrap();
    assert!(held.contains("first"));
    assert_ne!(fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(
        AuthStore::load_from(&path)
            .unwrap()
            .get(OPENROUTER_PROVIDER),
        Some(&AuthRecord::ApiKey {
            key: secret("second"),
        })
    );
    assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn auth_store_write_rejects_symlink_paths() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.json");
    let path = dir.path().join("auth.json");
    fs::write(&target, "{}\n").unwrap();
    symlink(&target, &path).unwrap();

    let mut store = AuthStore::default();
    store.records.insert(
        OPENROUTER_PROVIDER.to_string(),
        AuthRecord::ApiKey {
            key: secret("sk-or-123"),
        },
    );

    let err = store.write_to(&path).unwrap_err();

    assert!(matches!(err, AuthError::Write(_, _)));
}

#[cfg(unix)]
#[test]
fn auth_store_load_rejects_symlink_paths() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.json");
    let path = dir.path().join("auth.json");
    fs::write(&target, "{}\n").unwrap();
    symlink(&target, &path).unwrap();

    let err = AuthStore::load_from(&path).unwrap_err();

    assert!(matches!(err, AuthError::Read(_, _)));
}

#[test]
fn blank_env_values_do_not_override_stored_credentials() {
    let mut store = AuthStore::default();
    store.insert(
        OPENROUTER_PROVIDER,
        AuthRecord::ApiKey {
            key: secret("stored-openrouter-key"),
        },
    );
    let config = crate::config::Config {
        model: crate::config::ModelId::from_legacy(profile("openrouter"), "openai/gpt-6.1-sol"),
        ..crate::config::Config::default()
    };

    let resolved = resolve_credentials_for_provider(&config, &store, |key| {
        (key == OPENROUTER_API_KEY_ENV).then(String::new)
    })
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenRouterApiKey {
            key: secret("stored-openrouter-key")
        }
    );
}

#[tokio::test]
async fn startup_credential_resolution_refreshes_expiring_oauth_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let config = crate::config::Config::on_openai();
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("old-access"),
            refresh: secret("old-refresh"),
            expires: 1_000,
            account_id: Some("acct-1".to_string()),
        },
    );
    store.write_to(&path).unwrap();

    let resolved = resolve_credentials_for_startup_with(
        &config,
        &store,
        &path,
        |_| None,
        || Ok(1_000),
        |_refresh| async {
            Ok(openai_oauth::RefreshTokenResponse {
                id_token: None,
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_in: Some(3600),
            })
        },
    )
    .await
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenAiOAuth(OAuthCredentials {
            access: secret("new-access"),
            refresh: secret("new-refresh"),
            expires: 3_601_000,
            account_id: "acct-1".to_string(),
        })
    );
}

#[tokio::test]
async fn startup_uses_still_valid_oauth_token_when_refresh_fails() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let config = crate::config::Config::on_openai();
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("old-access"),
            refresh: secret("old-refresh"),
            expires: 1_200,
            account_id: Some("acct-1".to_string()),
        },
    );

    store.write_to(&path).unwrap();
    let resolved = resolve_credentials_for_startup_with(
        &config,
        &store,
        &path,
        |_| None,
        || Ok(1_000),
        |_refresh| async { Err(AuthError::OAuth("temporary refresh failure".to_string())) },
    )
    .await
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenAiOAuth(OAuthCredentials {
            access: secret("old-access"),
            refresh: secret("old-refresh"),
            expires: 1_200,
            account_id: "acct-1".to_string(),
        })
    );
}

#[tokio::test]
async fn startup_falls_back_to_the_env_key_when_an_expired_login_cannot_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let config = crate::config::Config::on_openai();
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("old-access"),
            refresh: secret("revoked"),
            expires: 500,
            account_id: Some("acct-1".to_string()),
        },
    );

    store.write_to(&path).unwrap();
    let resolved = resolve_credentials_for_startup_with(
        &config,
        &store,
        &path,
        |key| (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string()),
        || Ok(1_000),
        |_refresh| async { Err(AuthError::OAuth("refresh token revoked".to_string())) },
    )
    .await
    .unwrap();

    assert_eq!(
        resolved,
        ResolvedAuth::OpenAiApiKey {
            key: secret("env-openai-key")
        }
    );
}

#[tokio::test]
async fn startup_reports_the_refresh_failure_when_an_expired_login_has_no_env_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let config = crate::config::Config::on_openai();
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("old-access"),
            refresh: secret("revoked"),
            expires: 500,
            account_id: Some("acct-1".to_string()),
        },
    );
    store.write_to(&path).unwrap();

    let err = resolve_credentials_for_startup_with(
        &config,
        &store,
        &path,
        |_| None,
        || Ok(1_000),
        |_refresh| async { Err(AuthError::OAuth("refresh token revoked".to_string())) },
    )
    .await
    .unwrap_err();

    assert!(err.to_string().contains("refresh token revoked"));
}

#[test]
fn credential_status_is_available_when_credentials_resolve() {
    let status = status("openai", &AuthStore::default(), |key| {
        (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string())
    });

    assert_eq!(status, CredentialStatus::Available);
}

#[test]
fn credential_status_names_missing_openai_sources() {
    let status = status("openai", &AuthStore::default(), |_| None);

    assert_eq!(
        status,
        CredentialStatus::Missing {
            hint: "OpenAI credentials not found; run 'miso auth openai' or set OPENAI_API_KEY"
                .to_string()
        }
    );
}

#[test]
fn credential_status_names_missing_openrouter_sources() {
    let status = status("openrouter", &AuthStore::default(), |_| None);

    assert_eq!(
        status,
        CredentialStatus::Missing {
            hint: "OpenRouter credentials not found; run 'miso auth openrouter' or set OPENROUTER_API_KEY"
                .to_string()
        }
    );
}

#[test]
fn credential_status_is_available_for_an_oauth_record_and_prefers_it_over_env() {
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("access"),
            refresh: secret("refresh"),
            expires: u64::MAX,
            account_id: Some("acct-1".to_string()),
        },
    );

    let status = status("openai", &store, |key| {
        (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string())
    });
    assert_eq!(status, CredentialStatus::Available);

    let resolved = resolve("openai", &store, |key| {
        (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string())
    })
    .unwrap();
    assert!(matches!(resolved, ResolvedAuth::OpenAiOAuth(_)));
}

fn oauth_record_without_account_id() -> AuthStore {
    let mut store = AuthStore::default();
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: secret("access"),
            refresh: secret("refresh"),
            expires: u64::MAX,
            account_id: None,
        },
    );
    store
}

#[test]
fn unusable_oauth_record_falls_back_to_the_env_key() {
    let store = oauth_record_without_account_id();
    let env = |key: &str| (key == OPENAI_API_KEY_ENV).then(|| "env-openai-key".to_string());

    let resolved = resolve("openai", &store, env).unwrap();
    assert_eq!(
        resolved,
        ResolvedAuth::OpenAiApiKey {
            key: secret("env-openai-key")
        }
    );
    assert_eq!(status("openai", &store, env), CredentialStatus::Available);
}

#[test]
fn unusable_oauth_record_without_an_env_key_reports_the_oauth_problem() {
    let store = oauth_record_without_account_id();
    let text = "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'";

    let err = resolve("openai", &store, |_| None).unwrap_err();
    assert_eq!(err.to_string(), text);
    assert_eq!(
        status("openai", &store, |_| None),
        CredentialStatus::Missing {
            hint: text.to_string()
        }
    );
}

fn oauth_record() -> AuthRecord {
    AuthRecord::OAuth {
        access: secret("access"),
        refresh: secret("refresh"),
        expires: 42,
        account_id: Some("acct".to_string()),
    }
}

fn api_key_record() -> AuthRecord {
    AuthRecord::ApiKey {
        key: secret("sk-or"),
    }
}

#[test]
fn remove_auth_records_for_openai_drops_oauth_and_legacy_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(OPENAI_OAUTH_PROVIDER, oauth_record());
    store.insert(LEGACY_OPENAI_PROVIDER, oauth_record());
    store.insert(OPENROUTER_PROVIDER, api_key_record());
    store.write_to(&path).unwrap();

    remove_auth_records(&path, &profile("openai")).unwrap();

    let store = load_auth_store(&path).unwrap();
    assert_eq!(store.get(OPENAI_OAUTH_PROVIDER), None);
    assert_eq!(store.get(LEGACY_OPENAI_PROVIDER), None);
    assert_eq!(store.get(OPENROUTER_PROVIDER), Some(&api_key_record()));
}

#[test]
fn remove_auth_records_for_openrouter_keeps_openai_login() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(OPENAI_OAUTH_PROVIDER, oauth_record());
    store.insert(OPENROUTER_PROVIDER, api_key_record());
    store.write_to(&path).unwrap();

    remove_auth_records(&path, &profile("openrouter")).unwrap();

    let store = load_auth_store(&path).unwrap();
    assert_eq!(store.get(OPENROUTER_PROVIDER), None);
    assert_eq!(store.get(OPENAI_OAUTH_PROVIDER), Some(&oauth_record()));
}

#[test]
fn remove_auth_records_without_a_record_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");

    let err = remove_auth_records(&path, &profile("openai")).unwrap_err();

    assert!(matches!(err, AuthError::MissingCredentials(_)));
    assert!(!path.exists());
}

#[test]
fn persisted_record_debug_redacts_secrets() {
    let oauth = format!(
        "{:?}",
        PersistedAuthRecord::OAuth {
            access: "access-secret".into(),
            refresh: "refresh-secret".into(),
            expires: 42,
            account_id: Some("acct-1".into()),
        }
    );
    assert!(oauth.contains("OAuth") && oauth.contains("acct-1") && oauth.contains("42"));
    assert!(!oauth.contains("access-secret") && !oauth.contains("refresh-secret"));

    let key = format!(
        "{:?}",
        PersistedAuthRecord::ApiKey {
            key: "sk-secret".into()
        }
    );
    assert!(key.contains("ApiKey") && !key.contains("sk-secret"));
}

/// A `PATH` holding an executable `claude`, or an empty one.
fn path_with_claude(installed: bool) -> (tempfile::TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    if installed {
        let claude = dir.path().join("claude");
        fs::write(&claude, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.path().display().to_string();
    (dir, path)
}

#[test]
fn claude_agent_status_follows_the_injected_path() {
    let status = |path: &str| {
        let path = path.to_owned();
        credential_status(
            &ProviderKind::ClaudeAgent,
            &ProviderTable::built_in(),
            &AuthStore::default(),
            move |key| (key == "PATH").then(|| path.clone()),
        )
    };
    let (_found, with_claude) = path_with_claude(true);
    let (_empty, without) = path_with_claude(false);

    assert_eq!(status(&with_claude), CredentialStatus::Available);
    assert_eq!(
        status(&without),
        CredentialStatus::Missing {
            hint: "`claude` not found on the Daemon's PATH; install Claude Code".into()
        }
    );
    let unset = credential_status(
        &ProviderKind::ClaudeAgent,
        &ProviderTable::built_in(),
        &AuthStore::default(),
        |_| None,
    );
    assert!(matches!(unset, CredentialStatus::Missing { .. }));
}

#[test]
fn claude_agent_resolves_without_claude_or_a_stored_credential() {
    let resolved = resolve_credentials_for_kind(
        &ProviderKind::ClaudeAgent,
        &ProviderTable::built_in(),
        &AuthStore::default(),
        |_| None,
    );
    assert_eq!(resolved.unwrap(), ResolvedAuth::ClaudeCode);
}

#[test]
fn only_a_missing_credential_blocks_a_provider() {
    let available = CredentialStatus::Available;
    let missing = CredentialStatus::Missing {
        hint: "no key".into(),
    };
    for name in ["openai", "openrouter"] {
        assert_eq!(available.readiness(name), Readiness::Ready);
        assert_eq!(missing.readiness(name), Readiness::Blocked("no key"));
    }
    assert_eq!(
        available.readiness("claude-agent"),
        Readiness::Unchecked("Claude Code found")
    );
    assert_eq!(
        missing.readiness("claude-agent"),
        Readiness::Unchecked("no key")
    );
}

#[test]
fn logging_out_of_claude_agent_names_claude_and_leaves_the_auth_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("auth.json");
    let mut store = AuthStore::default();
    store.insert(OPENAI_OAUTH_PROVIDER, oauth_record());
    store.insert(OPENROUTER_PROVIDER, api_key_record());
    store.write_to(&path).unwrap();
    let before = std::fs::read(&path).unwrap();

    let err = remove_auth_records(&path, &profile("claude-agent")).unwrap_err();

    assert!(err.to_string().contains("claude auth logout"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
