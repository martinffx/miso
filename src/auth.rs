pub mod openai_oauth;

use crate::config::{
    CLAUDE_AGENT_PROVIDER, LEGACY_OPENAI_PROVIDER, ProviderDefinition, ProviderDefinitionKind,
    ProviderId, ProviderKind, ProviderTable,
};
pub use crate::config::{OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};
use crate::fs_private::absolute;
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
}

/// Placeholder printed in `Debug` output in place of a secret.
pub(crate) struct Redacted;

pub(crate) const REDACTED: Redacted = Redacted;

impl std::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        REDACTED.fmt(f)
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl std::fmt::Debug for PersistedAuthRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OAuth {
                expires,
                account_id,
                ..
            } => f
                .debug_struct("OAuth")
                .field("access", &REDACTED)
                .field("refresh", &REDACTED)
                .field("expires", expires)
                .field("account_id", account_id)
                .finish(),
            Self::ApiKey { .. } => f.debug_struct("ApiKey").field("key", &REDACTED).finish(),
        }
    }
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
            Ok(())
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

    fn remove(&mut self, provider: &str) -> bool {
        self.records.remove(provider).is_some()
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

/// A fully parsed OpenAI OAuth credential bundle: parsed once from a stored
/// `AuthRecord::OAuth` (`OAuthCredentials::try_new`, the only place that
/// turns `account_id: Option<String>` into a required field), rather than
/// re-checked at every place that later needs it. `auth.json`'s on-disk
/// shape is unaffected — a legacy record predating `chatgpt_account_id`
/// still loads into an `AuthRecord`; it just cannot become an
/// `OAuthCredentials` bundle until re-authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCredentials {
    pub access: SecretValue,
    pub refresh: SecretValue,
    pub expires: u64,
    pub account_id: String,
}

impl OAuthCredentials {
    fn try_new(
        access: SecretValue,
        refresh: SecretValue,
        expires: u64,
        account_id: Option<String>,
    ) -> Result<Self, AuthError> {
        let account_id = account_id.ok_or_else(|| {
            AuthError::MissingCredentials(
                "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
                    .to_string(),
            )
        })?;
        Ok(Self {
            access,
            refresh,
            expires,
            account_id,
        })
    }

    /// Whether this bundle is due for a refresh, per the shared OpenAI OAuth
    /// refresh window. The single source of truth for that comparison lives
    /// in `openai_oauth::should_refresh`; callers must not recompute it.
    pub fn needs_refresh(&self, now_ms: u64) -> bool {
        openai_oauth::should_refresh(self.expires, now_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedAuth {
    OpenAiApiKey {
        key: SecretValue,
    },
    OpenAiOAuth(OAuthCredentials),
    OpenRouterApiKey {
        key: SecretValue,
    },
    /// The token of a configured Provider Profile, read from its environment variable.
    ConfiguredToken {
        token: SecretValue,
    },
    /// Claude Code holds its own login: Miso stores and checks nothing.
    ClaudeCode,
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

/// `$XDG_DATA_HOME/miso/auth.json` on every OS, else under the OS's data directory. `dirs` reads the
/// variable on Linux only.
pub fn auth_store_path() -> Result<PathBuf, AuthError> {
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    auth_store_path_from(absolute(xdg_data_home).or_else(dirs::data_local_dir))
}

pub fn load_auth_store<P: AsRef<Path>>(path: P) -> Result<AuthStore, AuthError> {
    let path = path.as_ref();
    let mut store = AuthStore::load_from(path)?;
    if store.migrate_legacy_openai_oauth() {
        store.write_to(path)?;
    }
    Ok(store)
}

/// Loads the credential file only for a built-in Provider Profile, which may hold a stored OAuth
/// login or API key. A configured profile's token comes from its environment variable.
pub fn load_auth_store_for(
    definition: &ProviderDefinition,
    path: &Path,
) -> Result<AuthStore, AuthError> {
    match definition.kind() {
        ProviderDefinitionKind::BuiltIn { .. } => load_auth_store(path),
        _ => Ok(AuthStore::default()),
    }
}

/// Resolves the Model's credentials for startup, reading the credential file only for a built-in
/// Provider Profile: a configured profile's token comes from its environment variable.
pub async fn resolve_credentials_for_startup(
    config: &crate::config::Config,
    auth_path: &Path,
) -> Result<ResolvedAuth, AuthError> {
    let provider = config.model.provider();
    let kind = ProviderKind::resolve(&provider, &config.providers)
        .ok_or_else(|| AuthError::UnsupportedProvider(provider.to_string()))?;
    let resolved = match kind {
        ProviderKind::ClaudeAgent => ResolvedAuth::ClaudeCode,
        ProviderKind::Http(id) => {
            let definition = config
                .providers
                .get(&id)
                .ok_or_else(|| AuthError::UnsupportedProvider(provider.to_string()))?;
            let store = load_auth_store_for(definition, auth_path)?;
            resolve_credentials_for_definition(&provider, definition, &store, |key| {
                std::env::var(key).ok()
            })?
        }
    };
    finish_startup(
        resolved,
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
    mut get_env: F,
    now_ms: N,
    refresh_tokens: R,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
    N: FnOnce() -> Result<u64, AuthError>,
    R: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<openai_oauth::RefreshTokenResponse, AuthError>>,
{
    let resolved = resolve_credentials_for_provider(config, store, &mut get_env)?;
    finish_startup(resolved, auth_path, &mut get_env, now_ms, refresh_tokens).await
}

/// Refreshes an expiring OpenAI OAuth login and falls back to `OPENAI_API_KEY` when the refresh
/// fails and the stored token is not usable.
async fn finish_startup<F, N, R, Fut>(
    resolved: ResolvedAuth,
    auth_path: &Path,
    mut get_env: F,
    now_ms: N,
    refresh_tokens: R,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
    N: FnOnce() -> Result<u64, AuthError>,
    R: FnOnce(&str) -> Fut,
    Fut: Future<Output = Result<openai_oauth::RefreshTokenResponse, AuthError>>,
{
    match resolved {
        ResolvedAuth::OpenAiOAuth(credentials) => {
            let now_ms = now_ms()?;
            let expires = credentials.expires;
            let refreshed = openai_oauth::refresh_oauth_record_if_needed(
                auth_path,
                credentials.clone(),
                now_ms,
                refresh_tokens,
            )
            .await;
            match refreshed {
                Ok(refreshed) => Ok(ResolvedAuth::OpenAiOAuth(refreshed)),
                Err(_) if expires > now_ms => Ok(ResolvedAuth::OpenAiOAuth(credentials)),
                Err(err) => match usable_secret(get_env(OPENAI_API_KEY_ENV)) {
                    Some(key) => {
                        tracing::warn!(error = %err, "ChatGPT login could not be refreshed; using OPENAI_API_KEY");
                        Ok(ResolvedAuth::OpenAiApiKey { key })
                    }
                    None => Err(err),
                },
            }
        }
        other => Ok(other),
    }
}

/// Whether a provider can be used right now, and if not, what to do about it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CredentialStatus {
    Available,
    Missing { hint: String },
}

/// What a consumer does with a `CredentialStatus`: the one rule for every Provider Profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness<'a> {
    Ready,
    /// The credential is missing: choosing the provider is refused, with this hint.
    Blocked(&'a str),
    /// Only a guess, so never a reason to refuse; shown as this note.
    Unchecked(&'a str),
}

impl CredentialStatus {
    pub fn readiness(&self, provider: &str) -> Readiness<'_> {
        match (provider == CLAUDE_AGENT_PROVIDER, self) {
            (true, Self::Available) => Readiness::Unchecked("Claude Code found"),
            (true, Self::Missing { hint }) => Readiness::Unchecked(hint),
            (false, Self::Available) => Readiness::Ready,
            (false, Self::Missing { hint }) => Readiness::Blocked(hint),
        }
    }
}

/// Pure over the injected store and env: no network call and no OAuth refresh. For `claude-agent`
/// only a best guess, from the `PATH` of `get_env`: the lookup at launch uses the Session's.
pub fn credential_status<F>(
    kind: &ProviderKind,
    table: &ProviderTable,
    store: &AuthStore,
    mut get_env: F,
) -> CredentialStatus
where
    F: FnMut(&str) -> Option<String>,
{
    if *kind == ProviderKind::ClaudeAgent {
        let path = get_env("PATH").map(|path| vec![("PATH".into(), path.into())]);
        return match claude_agent::find_claude(&path.unwrap_or_default()) {
            Some(_) => CredentialStatus::Available,
            None => CredentialStatus::Missing {
                hint: "`claude` not found on the Daemon's PATH; install Claude Code".into(),
            },
        };
    }
    match resolve_credentials_for_kind(kind, table, store, get_env) {
        Ok(_) => CredentialStatus::Available,
        Err(err) => CredentialStatus::Missing {
            hint: err.to_string(),
        },
    }
}

pub fn resolve_credentials_for_provider<F>(
    config: &crate::config::Config,
    store: &AuthStore,
    get_env: F,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
{
    let provider = config.model.provider();
    let kind = ProviderKind::resolve(&provider, &config.providers)
        .ok_or_else(|| AuthError::UnsupportedProvider(provider.to_string()))?;
    resolve_credentials_for_kind(&kind, &config.providers, store, get_env)
}

/// Resolves the credential of one Provider Profile; `kind` came from `ProviderKind::resolve`
/// against `table`.
pub(crate) fn resolve_credentials_for_kind<F>(
    kind: &ProviderKind,
    table: &ProviderTable,
    store: &AuthStore,
    get_env: F,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
{
    match kind {
        ProviderKind::ClaudeAgent => Ok(ResolvedAuth::ClaudeCode),
        ProviderKind::Http(provider) => {
            let definition = table
                .get(provider)
                .ok_or_else(|| AuthError::UnsupportedProvider(provider.to_string()))?;
            resolve_credentials_for_definition(provider, definition, store, get_env)
        }
    }
}

fn resolve_credentials_for_definition<F>(
    provider: &ProviderId,
    definition: &ProviderDefinition,
    store: &AuthStore,
    mut get_env: F,
) -> Result<ResolvedAuth, AuthError>
where
    F: FnMut(&str) -> Option<String>,
{
    match provider.as_str() {
        LEGACY_OPENAI_PROVIDER => {
            if let Some(AuthRecord::OAuth {
                access,
                refresh,
                expires,
                account_id,
            }) = store.get(OPENAI_OAUTH_PROVIDER)
            {
                match OAuthCredentials::try_new(
                    access.clone(),
                    refresh.clone(),
                    *expires,
                    account_id.clone(),
                ) {
                    Ok(credentials) => return Ok(ResolvedAuth::OpenAiOAuth(credentials)),
                    // An unusable login must not block a working API key.
                    Err(err) => match usable_secret(get_env(OPENAI_API_KEY_ENV)) {
                        Some(key) => {
                            tracing::warn!(error = %err, "stored ChatGPT login is unusable; using OPENAI_API_KEY");
                            return Ok(ResolvedAuth::OpenAiApiKey { key });
                        }
                        None => return Err(err),
                    },
                }
            }
            if let Some(key) = usable_secret(get_env(OPENAI_API_KEY_ENV)) {
                return Ok(ResolvedAuth::OpenAiApiKey { key });
            }

            Err(AuthError::MissingCredentials(
                "OpenAI credentials not found; run 'miso auth openai' or set OPENAI_API_KEY"
                    .to_string(),
            ))
        }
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
        _ => match definition.kind() {
            ProviderDefinitionKind::Configured { credential } => {
                if let Some(token) = usable_secret(get_env(credential)) {
                    return Ok(ResolvedAuth::ConfiguredToken { token });
                }
                Err(AuthError::MissingCredentials(format!(
                    "{provider} credentials not found; set {credential}"
                )))
            }
            ProviderDefinitionKind::BuiltIn { .. } => {
                Err(AuthError::UnsupportedProvider(provider.to_string()))
            }
        },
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

pub fn store_openrouter_api_key<P: AsRef<Path>>(path: P, key: String) -> Result<(), AuthError> {
    let path = path.as_ref();
    let key = usable_secret(Some(key)).ok_or_else(|| {
        AuthError::MissingCredentials("OpenRouter API key must not be empty".to_string())
    })?;
    let mut store = load_auth_store(path)?;
    store.insert(OPENROUTER_PROVIDER, AuthRecord::ApiKey { key });
    store.write_to(path)
}

/// Removes every AuthRecord for `provider`, failing when there is none. `claude-agent` has none:
/// Claude Code keeps its own login, so the store is not read. OpenAI
/// also drops the legacy `openai` record, which would otherwise be migrated
/// back into `openai_oauth` on the next load.
pub fn remove_auth_records<P: AsRef<Path>>(
    path: P,
    provider: &ProviderId,
) -> Result<(), AuthError> {
    let path = path.as_ref();
    let keys: &[&str] = match ProviderKind::resolve(provider, &ProviderTable::built_in()) {
        Some(ProviderKind::ClaudeAgent) => {
            return Err(AuthError::MissingCredentials(
                "Miso keeps no Claude login; run `claude auth logout`".to_string(),
            ));
        }
        Some(ProviderKind::Http(_)) if provider.as_str() == LEGACY_OPENAI_PROVIDER => {
            &[OPENAI_OAUTH_PROVIDER, LEGACY_OPENAI_PROVIDER]
        }
        Some(ProviderKind::Http(_)) if provider.as_str() == OPENROUTER_PROVIDER => {
            &[OPENROUTER_PROVIDER]
        }
        _ => return Err(AuthError::UnsupportedProvider(provider.to_string())),
    };
    let mut store = load_auth_store(path)?;
    let mut removed = false;
    for key in keys {
        removed |= store.remove(key);
    }
    if !removed {
        return Err(AuthError::MissingCredentials(format!(
            "no saved credential for {provider}"
        )));
    }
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
mod tests;
