pub mod openai_oauth;

use crate::config::LEGACY_OPENAI_PROVIDER;
pub use crate::config::{OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";
const OPENROUTER_API_KEY_ENV: &str = "OPENROUTER_API_KEY";

#[derive(Clone)]
pub struct SecretValue(SecretString);

impl SecretValue {
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }

    pub fn into_secret_string(self) -> SecretString {
        self.0
    }
}

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl PartialEq for SecretValue {
    fn eq(&self, other: &Self) -> bool {
        self.expose_secret() == other.expose_secret()
    }
}

impl Eq for SecretValue {}

impl From<String> for SecretValue {
    fn from(value: String) -> Self {
        Self(SecretString::from(value))
    }
}

impl From<&str> for SecretValue {
    fn from(value: &str) -> Self {
        Self::from(value.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthRecord {
    OAuth {
        access: SecretValue,
        refresh: SecretValue,
        expires: u64,
        account_id: Option<String>,
    },
    ApiKey {
        key: SecretValue,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthStore {
    records: BTreeMap<String, AuthRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
enum PersistedAuthRecord {
    #[serde(rename = "oauth")]
    OAuth {
        access: String,
        refresh: String,
        expires: u64,
        #[serde(default)]
        account_id: Option<String>,
    },
    #[serde(rename = "api_key")]
    ApiKey { key: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
struct PersistedAuthStore {
    records: BTreeMap<String, PersistedAuthRecord>,
}

impl From<&AuthStore> for PersistedAuthStore {
    fn from(store: &AuthStore) -> Self {
        Self {
            records: store
                .records
                .iter()
                .map(|(provider, record)| (provider.clone(), PersistedAuthRecord::from(record)))
                .collect(),
        }
    }
}

impl From<PersistedAuthStore> for AuthStore {
    fn from(store: PersistedAuthStore) -> Self {
        Self {
            records: store
                .records
                .into_iter()
                .map(|(provider, record)| (provider, AuthRecord::from(record)))
                .collect(),
        }
    }
}

impl From<&AuthRecord> for PersistedAuthRecord {
    fn from(record: &AuthRecord) -> Self {
        match record {
            AuthRecord::OAuth {
                access,
                refresh,
                expires,
                account_id,
            } => Self::OAuth {
                access: access.expose_secret().to_string(),
                refresh: refresh.expose_secret().to_string(),
                expires: *expires,
                account_id: account_id.clone(),
            },
            AuthRecord::ApiKey { key } => Self::ApiKey {
                key: key.expose_secret().to_string(),
            },
        }
    }
}

impl From<PersistedAuthRecord> for AuthRecord {
    fn from(record: PersistedAuthRecord) -> Self {
        match record {
            PersistedAuthRecord::OAuth {
                access,
                refresh,
                expires,
                account_id,
            } => Self::OAuth {
                access: SecretValue::from(access),
                refresh: SecretValue::from(refresh),
                expires,
                account_id,
            },
            PersistedAuthRecord::ApiKey { key } => Self::ApiKey {
                key: SecretValue::from(key),
            },
        }
    }
}

impl AuthStore {
    pub fn load_from<P: AsRef<Path>>(path: P) -> Result<Self, AuthError> {
        let path = path.as_ref();
        ensure_auth_store_path_not_symlink(path, AuthError::Read)?;
        if !path.exists() {
            return Ok(Self::default());
        }

        repair_private_permissions(path)?;

        let contents =
            fs::read_to_string(path).map_err(|err| AuthError::Read(path.to_path_buf(), err))?;
        let persisted = serde_json::from_str::<PersistedAuthStore>(&contents)
            .map_err(|err| AuthError::Parse(path.to_path_buf(), err))?;
        Ok(persisted.into())
    }

    pub fn write_to<P: AsRef<Path>>(&self, path: P) -> Result<(), AuthError> {
        let path = path.as_ref();
        ensure_auth_store_path_not_symlink(path, AuthError::Write)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| AuthError::Write(parent.to_path_buf(), err))?;
        }

        let contents = serde_json::to_string_pretty(&PersistedAuthStore::from(self))
            .map_err(|err| AuthError::Parse(path.to_path_buf(), err))?;

        #[cfg(unix)]
        {
            use std::fs::Permissions;
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            use std::os::unix::fs::PermissionsExt;

            let mut file = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map_err(|err| AuthError::Write(path.to_path_buf(), err))?;
            file.write_all(contents.as_bytes())
                .map_err(|err| AuthError::Write(path.to_path_buf(), err))?;
            fs::set_permissions(path, Permissions::from_mode(0o600))
                .map_err(|err| AuthError::Write(path.to_path_buf(), err))?;
            return Ok(());
        }

        #[cfg(not(unix))]
        {
            fs::write(path, contents).map_err(|err| AuthError::Write(path.to_path_buf(), err))
        }
    }

    pub fn get(&self, provider: &str) -> Option<&AuthRecord> {
        self.records.get(provider)
    }

    pub fn insert(&mut self, provider: impl Into<String>, record: AuthRecord) {
        self.records.insert(provider.into(), record);
    }

    fn migrate_legacy_openai_oauth(&mut self) -> bool {
        if self.records.contains_key(OPENAI_OAUTH_PROVIDER) {
            return false;
        }

        let Some(AuthRecord::OAuth {
            access,
            refresh,
            expires,
            account_id,
        }) = self.records.get(LEGACY_OPENAI_PROVIDER).cloned()
        else {
            return false;
        };

        self.records.insert(
            OPENAI_OAUTH_PROVIDER.to_string(),
            AuthRecord::OAuth {
                access,
                refresh,
                expires,
                account_id,
            },
        );
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedAuth {
    OpenAiApiKey {
        key: SecretValue,
    },
    OpenAiOAuth {
        access: SecretValue,
        refresh: SecretValue,
        expires: u64,
        account_id: String,
    },
    OpenRouterApiKey {
        key: SecretValue,
    },
}

pub(crate) fn auth_store_path_from(base_dir: Option<PathBuf>) -> Result<PathBuf, AuthError> {
    base_dir
        .map(|dir| dir.join("miso").join("auth.json"))
        .ok_or_else(|| {
            AuthError::MissingCredentials(
                "unable to resolve a local data directory for auth storage; set HOME or XDG_DATA_HOME"
                    .to_string(),
            )
        })
}

pub fn auth_store_path() -> Result<PathBuf, AuthError> {
    auth_store_path_from(dirs::data_local_dir())
}

pub fn load_auth_store<P: AsRef<Path>>(path: P) -> Result<AuthStore, AuthError> {
    let path = path.as_ref();
    let mut store = AuthStore::load_from(path)?;
    if store.migrate_legacy_openai_oauth() {
        store.write_to(path)?;
    }
    Ok(store)
}

pub async fn resolve_credentials_for_startup(
    config: &crate::config::Config,
    store: &AuthStore,
    auth_path: &Path,
) -> Result<ResolvedAuth, AuthError> {
    resolve_credentials_for_startup_with(
        config,
        store,
        auth_path,
        |key| std::env::var(key).ok(),
        openai_oauth::current_time_ms,
        |refresh_token| {
            let refresh_token = refresh_token.to_string();
            async move { openai_oauth::refresh_access_token(&refresh_token).await }
        },
    )
    .await
}

pub async fn resolve_credentials_for_startup_with<F, N, R, Fut>(
    config: &crate::config::Config,
    store: &AuthStore,
    auth_path: &Path,
    get_env: F,
    now_ms: N,
    refresh_tokens: R,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
    N: FnOnce() -> Result<u64, AuthError>,
    R: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<openai_oauth::RefreshTokenResponse, AuthError>>,
{
    let resolved = resolve_credentials_for_provider(config, store, get_env)?;
    match resolved {
        ResolvedAuth::OpenAiOAuth {
            access,
            refresh,
            expires,
            account_id,
        } => {
            let now_ms = now_ms()?;
            let refreshed = openai_oauth::refresh_oauth_record_if_needed(
                auth_path,
                access.clone(),
                refresh.clone(),
                expires,
                Some(account_id.clone()),
                now_ms,
                refresh_tokens,
            )
            .await;
            match refreshed {
                Ok(refreshed) => Ok(ResolvedAuth::OpenAiOAuth {
                    access: refreshed.access,
                    refresh: refreshed.refresh,
                    expires: refreshed.expires,
                    account_id: refreshed.account_id,
                }),
                Err(_) if expires > now_ms => Ok(ResolvedAuth::OpenAiOAuth {
                    access,
                    refresh,
                    expires,
                    account_id,
                }),
                Err(err) => Err(err),
            }
        }
        other => Ok(other),
    }
}

pub fn resolve_credentials_for_provider<F>(
    config: &crate::config::Config,
    store: &AuthStore,
    mut get_env: F,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
{
    match config.provider.as_str() {
        OPENAI_API_KEY_PROVIDER => {
            if let Some(key) = usable_secret(get_env(OPENAI_API_KEY_ENV)) {
                return Ok(ResolvedAuth::OpenAiApiKey { key });
            }

            Err(AuthError::MissingCredentials(
                "OpenAI API key not found; set OPENAI_API_KEY".to_string(),
            ))
        }
        OPENAI_OAUTH_PROVIDER => match store.get(OPENAI_OAUTH_PROVIDER) {
            Some(AuthRecord::OAuth {
                access,
                refresh,
                expires,
                account_id,
            }) => Ok(ResolvedAuth::OpenAiOAuth {
                access: access.clone(),
                refresh: refresh.clone(),
                expires: *expires,
                account_id: required_openai_account_id(account_id.clone())?,
            }),
            _ => Err(AuthError::MissingCredentials(
                "OpenAI OAuth credentials not found; run 'miso auth openai'".to_string(),
            )),
        },
        OPENROUTER_PROVIDER => {
            if let Some(key) = usable_secret(get_env(OPENROUTER_API_KEY_ENV)) {
                return Ok(ResolvedAuth::OpenRouterApiKey { key });
            }

            match store.get(OPENROUTER_PROVIDER) {
                Some(AuthRecord::ApiKey { key }) => {
                    Ok(ResolvedAuth::OpenRouterApiKey { key: key.clone() })
                }
                _ => Err(AuthError::MissingCredentials(
                    "OpenRouter credentials not found; run 'miso auth openrouter' or set OPENROUTER_API_KEY"
                        .to_string(),
                )),
            }
        }
        other => Err(AuthError::UnsupportedProvider(other.to_string())),
    }
}

fn usable_secret(value: Option<String>) -> Option<SecretValue> {
    value.and_then(|secret| {
        let trimmed = secret.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(SecretValue::from(trimmed.to_string()))
        }
    })
}

fn required_openai_account_id(account_id: Option<String>) -> Result<String, AuthError> {
    account_id.ok_or_else(|| {
        AuthError::MissingCredentials(
            "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
                .to_string(),
        )
    })
}

pub fn store_openrouter_api_key<P: AsRef<Path>>(path: P, key: String) -> Result<(), AuthError> {
    let path = path.as_ref();
    let key = usable_secret(Some(key)).ok_or_else(|| {
        AuthError::MissingCredentials("OpenRouter API key must not be empty".to_string())
    })?;
    let mut store = load_auth_store(path)?;
    store.insert(OPENROUTER_PROVIDER, AuthRecord::ApiKey { key });
    store.write_to(path)
}

fn repair_private_permissions(path: &Path) -> Result<(), AuthError> {
    #[cfg(unix)]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        ensure_auth_store_path_not_symlink(path, AuthError::Read)?;
        fs::set_permissions(path, Permissions::from_mode(0o600))
            .map_err(|err| AuthError::Read(path.to_path_buf(), err))?;
    }

    Ok(())
}

fn ensure_auth_store_path_not_symlink(
    path: &Path,
    map_error: fn(PathBuf, io::Error) -> AuthError,
) -> Result<(), AuthError> {
    #[cfg(unix)]
    {
        // This is best-effort hardening for a user-owned auth store path.
        // Stronger descriptor-based no-follow handling is deferred until the
        // extra platform-specific file-opening complexity is justified here.
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(map_error(
                    path.to_path_buf(),
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "auth store path must not be a symlink",
                    ),
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(map_error(path.to_path_buf(), err)),
        }
    }

    Ok(())
}

pub fn store_openai_oauth_record<P: AsRef<Path>>(
    path: P,
    access: String,
    refresh: String,
    expires: u64,
    account_id: Option<String>,
) -> Result<(), AuthError> {
    let path = path.as_ref();
    let mut store = load_auth_store(path)?;
    store.insert(
        OPENAI_OAUTH_PROVIDER,
        AuthRecord::OAuth {
            access: SecretValue::from(access),
            refresh: SecretValue::from(refresh),
            expires,
            account_id,
        },
    );
    store.write_to(path)
}

#[derive(Debug)]
pub enum AuthError {
    Read(std::path::PathBuf, std::io::Error),
    Parse(std::path::PathBuf, serde_json::Error),
    Write(std::path::PathBuf, std::io::Error),
    MissingCredentials(String),
    OAuth(String),
    UnsupportedProvider(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Read(path, err) => {
                write!(f, "Failed to read auth store {}: {}", path.display(), err)
            }
            AuthError::Parse(path, err) => {
                write!(f, "Failed to parse auth store {}: {}", path.display(), err)
            }
            AuthError::Write(path, err) => {
                write!(f, "Failed to write auth store {}: {}", path.display(), err)
            }
            AuthError::MissingCredentials(message) => f.write_str(message),
            AuthError::OAuth(message) => f.write_str(message),
            AuthError::UnsupportedProvider(provider) => {
                write!(f, "unsupported provider '{provider}'")
            }
        }
    }
}

impl std::error::Error for AuthError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    fn secret(value: &str) -> SecretValue {
        SecretValue::from(value)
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
    fn openai_api_key_env_resolves_for_openai_api_key_provider() {
        let config = crate::config::Config {
            provider: OPENAI_API_KEY_PROVIDER.to_string(),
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
            provider: OPENROUTER_PROVIDER.to_string(),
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
    fn missing_openai_api_key_credentials_produce_setup_instructions() {
        let config = crate::config::Config {
            provider: OPENAI_API_KEY_PROVIDER.to_string(),
            ..crate::config::Config::default()
        };

        let err =
            resolve_credentials_for_provider(&config, &AuthStore::default(), |_| None).unwrap_err();

        assert_eq!(
            err.to_string(),
            "OpenAI API key not found; set OPENAI_API_KEY"
        );
    }

    #[test]
    fn missing_openai_oauth_credentials_produce_setup_instructions() {
        let config = crate::config::Config::default();

        let err =
            resolve_credentials_for_provider(&config, &AuthStore::default(), |_| None).unwrap_err();

        assert_eq!(
            err.to_string(),
            "OpenAI OAuth credentials not found; run 'miso auth openai'"
        );
    }

    #[test]
    fn missing_openrouter_credentials_produce_setup_instructions() {
        let config = crate::config::Config {
            provider: OPENROUTER_PROVIDER.to_string(),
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
            provider: OPENROUTER_PROVIDER.to_string(),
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
        let config = crate::config::Config::default();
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
            ResolvedAuth::OpenAiOAuth {
                access: secret("new-access"),
                refresh: secret("new-refresh"),
                expires: 3_601_000,
                account_id: "acct-1".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn startup_uses_still_valid_oauth_token_when_refresh_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let config = crate::config::Config::default();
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
            ResolvedAuth::OpenAiOAuth {
                access: secret("old-access"),
                refresh: secret("old-refresh"),
                expires: 1_200,
                account_id: "acct-1".to_string(),
            }
        );
    }
}
