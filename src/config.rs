use crate::agent::types::Effort;
use crate::prompt::{
    CODE_MODE_ID, PromptDiagnostic, PromptMode, PromptModeRegistry, label_from_prompt_body,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

mod edit;
mod mcp;
mod mcp_json;
mod project_servers;
mod provider_kind;
mod providers;
mod sandbox;
mod settings;
mod spinner_verbs;
mod trust;
pub use edit::save;
pub use mcp::{MAX_ECHO_CHARS, McpConfig, McpProblem, ResolvedMcpServer, ResolvedTransport};
pub use mcp_json::{
    ProjectServerSummary, ProjectServers, ProjectServersSummary, ServerTarget,
    load as load_project_servers,
};
pub use project_servers::{
    FileHash, ProjectServerDecision, ProjectServerDecisions, ProjectServerStanding, ServerAnswer,
};
pub use provider_kind::ProviderKind;
pub use providers::{
    CredentialHeader, Endpoint, ModelNames, ProviderDefinition, ProviderDefinitionKind, ProviderId,
    ProviderIdError, ProviderTable,
};
pub use sandbox::SandboxMode;
pub use settings::{ConfigState, EnvLock, SavedDefaults, Setting, SettingKey, ToolLimit};
pub use spinner_verbs::SpinnerVerbs;
pub use trust::{DirectoryTrust, Projects, TrustKey, TrustStanding, home_of};

pub const OPENAI_OAUTH_PROVIDER: &str = "openai_oauth";
pub const OPENAI_API_KEY_PROVIDER: &str = "openai_api_key";
pub const OPENROUTER_PROVIDER: &str = "openrouter";
pub const CLAUDE_AGENT_PROVIDER: &str = "claude-agent";
pub(crate) const LEGACY_OPENAI_PROVIDER: &str = "openai";
const DEFAULT_MODEL: &str = "openrouter/deepseek/deepseek-v4.1-flash-1017";
pub const DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS: u64 = 2_000;

/// A provider-qualified model, e.g. `openrouter/moonshotai/kimi-k3`: the first
/// segment names the Provider Profile and the rest is the model sent to it.
/// Parsed once, so holders never re-check that the provider name is valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelId {
    // Both `Box<str>`s keep `Session`, and the events that carry one, under the large-enum-variant limit.
    provider: ProviderId,
    model: Box<str>,
}

impl ModelId {
    pub fn provider(&self) -> ProviderId {
        self.provider.clone()
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Builds a `ModelId` from a separate provider and model, as older configs
    /// stored them. The model may already carry the provider's own prefix
    /// (`openai` + `openai/gpt-6.1-sol`, `claude-agent` + `claude-agent/opus`),
    /// which is not doubled. OpenRouter models are kept as typed.
    pub fn from_legacy(provider: ProviderId, model: &str) -> Self {
        // An OpenRouter model such as `openrouter/auto` is a real model id.
        let own_prefix = match provider.as_str() {
            LEGACY_OPENAI_PROVIDER => "openai/",
            CLAUDE_AGENT_PROVIDER => "claude-agent/",
            _ => "",
        };
        let model = model
            .strip_prefix(own_prefix)
            .filter(|rest| !rest.is_empty())
            .unwrap_or(model);
        Self {
            provider,
            model: model.into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelIdError {
    #[error("model '{0}' must be written as <provider>/<model>")]
    MissingProvider(String),
    #[error(transparent)]
    Provider(#[from] ProviderIdError),
    #[error("model '{0}' has no model name")]
    EmptyModel(String),
}

impl std::str::FromStr for ModelId {
    type Err = ModelIdError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let (provider, model) = raw
            .split_once('/')
            .ok_or_else(|| ModelIdError::MissingProvider(raw.to_string()))?;
        let provider = ProviderId::from_spelling(provider)?;
        if model.trim().is_empty() {
            return Err(ModelIdError::EmptyModel(raw.to_string()));
        }
        Ok(Self {
            provider,
            model: model.into(),
        })
    }
}

impl std::fmt::Display for ModelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.model)
    }
}

impl<'de> Deserialize<'de> for ModelId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

impl Serialize for ModelId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(default)]
pub struct ToolLimits {
    pub arguments_bytes: NonZeroUsize,
    pub calls_per_turn: NonZeroUsize,
    pub concurrent_tools: NonZeroUsize,
    pub edit_source_bytes: NonZeroUsize,
    pub edit_result_bytes: NonZeroUsize,
    pub skill_source_bytes: NonZeroUsize,
    pub materialization_output_bytes: NonZeroUsize,
    pub read_source_bytes: NonZeroUsize,
    pub read_output_bytes: NonZeroUsize,
    pub read_lines: NonZeroUsize,
    pub read_line_chars: NonZeroUsize,
    pub write_content_bytes: NonZeroUsize,
    pub shell_command_bytes: NonZeroUsize,
    pub shell_default_timeout_ms: NonZeroUsize,
    pub shell_max_timeout_ms: NonZeroUsize,
    pub shell_drain_timeout_ms: NonZeroUsize,
    pub shell_output_bytes: NonZeroUsize,
    pub shell_live_output_bytes: NonZeroUsize,
    pub shell_live_output_lines: NonZeroUsize,
    pub progress_queue_capacity: NonZeroUsize,
    pub progress_text_bytes: NonZeroUsize,
    pub progress_data_bytes: NonZeroUsize,
    pub scheduler_signal_capacity: NonZeroUsize,
    pub projection_tool_output_chars: NonZeroUsize,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            arguments_bytes: nz(1024 * 1024),
            calls_per_turn: nz(4096),
            concurrent_tools: nz(128),
            edit_source_bytes: nz(10 * 1024 * 1024),
            edit_result_bytes: nz(10 * 1024 * 1024),
            skill_source_bytes: nz(51200),
            materialization_output_bytes: nz(262144),
            read_source_bytes: nz(10485760),
            read_output_bytes: nz(51200),
            read_lines: nz(2000),
            read_line_chars: nz(2000),
            write_content_bytes: nz(1048576),
            shell_command_bytes: nz(4096),
            shell_default_timeout_ms: nz(120000),
            shell_max_timeout_ms: nz(600000),
            shell_drain_timeout_ms: nz(2000),
            shell_output_bytes: nz(4096),
            shell_live_output_bytes: nz(2048),
            shell_live_output_lines: nz(10),
            progress_queue_capacity: nz(16),
            progress_text_bytes: nz(2048),
            progress_data_bytes: nz(16384),
            scheduler_signal_capacity: nz(32),
            projection_tool_output_chars: nz(24000),
        }
    }
}

/// Builds a `NonZeroUsize` from a literal known to be positive. Panics only
/// if a call site passes zero, which would be a bug in this file, not
/// something reachable from configuration input.
const fn nz(value: usize) -> NonZeroUsize {
    match NonZeroUsize::new(value) {
        Some(value) => value,
        None => panic!("tool limit default must be non-zero"),
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ToolsConfig {
    #[serde(default)]
    pub limits: ToolLimits,
}

/// User-configured Permission Rules, kept as text. They are resolved where the app is wired
/// (`ShellRules::lenient`, `McpRules::lenient`, `ReadRoot::resolve_all`), after logging has started, so a rule that
/// does not parse or a directory that is gone is skipped with a warning in `miso.log`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PermissionsConfig {
    /// Shell globs that may skip the approval prompt, e.g. `"cargo test *"`.
    pub shell: Vec<String>,
    /// MCP Rules that may skip the approval prompt, `server/tool` or `server/*`.
    pub mcp: Vec<String>,
    /// Extra directories the agent may read but not change, e.g. `"~/code/other-repo"`.
    pub read_roots: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentsConfig {
    pub max_concurrent: usize,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 128,
        }
    }
}

/// A parsed `model` setting: pinned to a provider, or a bare model name that takes the provider
/// of whoever applies it (the default for `Config`, the parent for an agent definition).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelSetting {
    Pinned(ModelId),
    Bare(String),
}

/// Reads a model setting. With a provider, the pair is the legacy two-key form and pins that
/// provider; without one, `<provider>/<model>` pins itself and any other string is a bare model.
/// Parsed once, here, so agent definitions apply the one rule.
pub fn parse_model_setting(
    provider: Option<ProviderId>,
    raw: &str,
) -> Result<ModelSetting, String> {
    if raw.trim().is_empty() {
        return Err("model must not be empty".to_string());
    }
    match (provider, raw.parse::<ModelId>()) {
        (Some(provider), _) => Ok(ModelSetting::Pinned(ModelId::from_legacy(provider, raw))),
        (None, Ok(id)) => Ok(ModelSetting::Pinned(id)),
        (None, Err(err @ ModelIdError::EmptyModel(_))) => Err(err.to_string()),
        (None, Err(_)) => Ok(ModelSetting::Bare(raw.to_owned())),
    }
}

fn resolve_model(
    provider: Option<ProviderId>,
    fallback: ProviderId,
    raw: &str,
) -> Result<ModelId, String> {
    if raw.trim().is_empty() {
        return Err("model must not be empty".to_string());
    }
    if let Some(provider) = provider {
        return Ok(ModelId::from_legacy(provider, raw));
    }
    if raw.contains('/') {
        return raw.parse::<ModelId>().map_err(|err| err.to_string());
    }
    Ok(ModelId::from_legacy(fallback, raw))
}

fn default_provider() -> ProviderId {
    ProviderId::new(LEGACY_OPENAI_PROVIDER).expect("the built-in Provider Profile name is valid")
}

/// Static configuration read once at startup.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(try_from = "RawConfig"))]
pub struct Config {
    pub theme: String,
    pub log_level: String,
    pub model: ModelId,
    pub mode: String,
    pub reasoning_effort: Option<Effort>,
    pub file_reference_git_timeout_ms: u64,
    pub tools: ToolsConfig,
    pub agents: AgentsConfig,
    pub permissions: PermissionsConfig,
    pub sandbox: SandboxMode,
    pub spinner_verbs: SpinnerVerbs,
    /// Whether Claude Code's own prompt stays under Miso's for `claude-agent`. Read at startup
    /// only: it is not a setting in `/config`.
    pub claude_code_prompt: bool,
    /// From the `[keybinds]` table, which `RawConfig` ignores: see `load_with_state_from_env`.
    pub keymap: crate::keymap::Keymap,
    /// The built-in and configured Provider Profiles.
    pub providers: ProviderTable,
    /// From the `[mcp]` table, which `RawConfig` ignores. Never part of Saved Defaults.
    pub mcp: McpConfig,
}

/// The config file as written: the `provider` key is only meaningful next to a
/// bare `model`, and is folded into `Config::model` once, in `TryFrom`.
#[derive(Deserialize)]
struct RawConfig {
    #[serde(default)]
    theme: String,
    #[serde(default = "default_log_level")]
    log_level: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    reasoning_effort: Option<Effort>,
    #[serde(default = "default_file_reference_git_timeout_ms")]
    file_reference_git_timeout_ms: u64,
    #[serde(default)]
    tools: ToolsConfig,
    #[serde(default)]
    agents: AgentsConfig,
    #[serde(default)]
    permissions: PermissionsConfig,
    #[serde(default)]
    decision_model: Option<String>,
    /// Accepted and type-checked here; read through Saved Defaults.
    #[serde(default, rename = "auto_approval")]
    _auto_approval: bool,
    #[serde(default)]
    sandbox: sandbox::RawSandbox,
    #[serde(default)]
    spinner_verbs: spinner_verbs::RawSpinnerVerbs,
    #[serde(default = "default_claude_code_prompt")]
    claude_code_prompt: bool,
    #[serde(default)]
    providers: Option<toml::Table>,
    #[serde(default)]
    openrouter: Option<toml::Table>,
    #[serde(default)]
    openai: Option<toml::Table>,
}

impl Config {
    fn try_from_raw(raw: RawConfig, model_names: &ModelNames) -> Result<Self, String> {
        let providers = ProviderTable::parse_with_overrides(
            raw.providers.as_ref(),
            raw.openrouter.as_ref(),
            raw.openai.as_ref(),
        )?;
        let provider = raw
            .provider
            .as_deref()
            .map(|raw| known_provider(raw, &providers))
            .transpose()?;
        let model = match raw.model.as_deref() {
            Some(model) => {
                let model = resolve_model(provider, default_provider(), model)?;
                known_model_provider(&model, &providers)?;
                model
            }
            None => default_model_for(provider.as_ref(), &providers, model_names),
        };
        // Rejects a malformed value; the parsed model is read through Saved Defaults.
        if let Some(raw) = raw.decision_model.as_deref() {
            let model: ModelId = raw.parse().map_err(|err: ModelIdError| err.to_string())?;
            known_model_provider(&model, &providers)?;
        }
        Ok(Self {
            theme: raw.theme,
            log_level: raw.log_level,
            model,
            mode: raw.mode,
            reasoning_effort: raw.reasoning_effort,
            file_reference_git_timeout_ms: raw.file_reference_git_timeout_ms,
            tools: raw.tools,
            agents: raw.agents,
            permissions: raw.permissions,
            sandbox: raw.sandbox.into_mode(),
            spinner_verbs: raw.spinner_verbs.into(),
            claude_code_prompt: raw.claude_code_prompt,
            keymap: crate::keymap::Keymap::default(),
            providers,
            mcp: McpConfig::default(),
        })
    }
}

#[cfg(test)]
impl TryFrom<RawConfig> for Config {
    type Error = String;

    fn try_from(raw: RawConfig) -> Result<Self, Self::Error> {
        Self::try_from_raw(raw, &ModelNames::default())
    }
}

fn known_provider(raw: &str, providers: &ProviderTable) -> Result<ProviderId, String> {
    let provider =
        ProviderId::from_spelling(raw).map_err(|_| unsupported_provider(raw, providers))?;
    if ProviderKind::resolve(&provider, providers).is_none() {
        return Err(unsupported_provider(raw, providers));
    }
    Ok(provider)
}

pub(crate) fn known_model_provider(
    model: &ModelId,
    providers: &ProviderTable,
) -> Result<(), String> {
    let provider = model.provider();
    if ProviderKind::resolve(&provider, providers).is_none() {
        return Err(unsupported_provider(provider.as_str(), providers));
    }
    Ok(())
}

fn unsupported_provider(raw: &str, providers: &ProviderTable) -> String {
    let supported = ProviderKind::all(providers)
        .iter()
        .map(|kind| kind.id().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "unsupported provider '{raw}'; supported providers: {supported}; add a Provider Profile with `[providers.<name>]` in miso.toml"
    )
}

/// Validates `MISO_PROVIDER` before deserialization, against the built-in profiles and the
/// file's `[providers]` keys. Returns the normalised Provider Profile name.
fn known_env_provider(raw: &str, table: &toml::Table) -> Result<ProviderId, String> {
    let supported = || {
        let mut names = vec![
            LEGACY_OPENAI_PROVIDER.to_string(),
            OPENROUTER_PROVIDER.to_string(),
            CLAUDE_AGENT_PROVIDER.to_string(),
        ];
        if let Some(providers) = table.get("providers").and_then(toml::Value::as_table) {
            for name in providers.keys() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        names.sort();
        names.join(", ")
    };
    let provider = ProviderId::from_spelling(raw).map_err(|_| {
        format!(
            "unsupported provider '{raw}'; supported providers: {}",
            supported()
        )
    })?;
    let configured = table
        .get("providers")
        .and_then(toml::Value::as_table)
        .is_some_and(|providers| providers.contains_key(provider.as_str()));
    let built_in = ProviderKind::resolve(&provider, &ProviderTable::built_in()).is_some();
    if !built_in && !configured {
        return Err(format!(
            "unsupported provider '{raw}'; supported providers: {}",
            supported()
        ));
    }
    Ok(provider)
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: String::new(),
            log_level: default_log_level(),
            model: default_model(),
            mode: default_mode(),
            reasoning_effort: None,
            file_reference_git_timeout_ms: default_file_reference_git_timeout_ms(),
            tools: ToolsConfig::default(),
            agents: AgentsConfig::default(),
            permissions: PermissionsConfig::default(),
            sandbox: SandboxMode::default(),
            spinner_verbs: SpinnerVerbs::default(),
            claude_code_prompt: default_claude_code_prompt(),
            keymap: crate::keymap::Keymap::default(),
            providers: ProviderTable::built_in(),
            mcp: McpConfig::default(),
        }
    }
}

#[cfg(test)]
impl Config {
    /// The default Config started on the OpenAI provider, for tests that depend on the starting
    /// provider rather than on the built-in default.
    pub(crate) fn on_openai() -> Self {
        Self {
            model: ModelId::from_legacy(default_provider(), "gpt-6.2-sol"),
            ..Self::default()
        }
    }
}

fn default_claude_code_prompt() -> bool {
    true
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_model() -> ModelId {
    DEFAULT_MODEL
        .parse()
        .expect("DEFAULT_MODEL is a valid Model ID")
}

/// The default model: the config's default when no profile is named, a built-in's constant when
/// its profile is named, or a configured profile's first model alphabetically, falling back to
/// the config's default when the profile lists no models.
// review-decision: a configured provider with no cached models can fall back to OpenRouter and fail on OpenRouter credentials — the approved empty-list rule explicitly selects the configured default for both provider config and MISO_PROVIDER, so rejecting it would change that contract. Reconsider if the empty-list default-model rule is reopened.
fn default_model_for(
    provider: Option<&ProviderId>,
    providers: &ProviderTable,
    names: &ModelNames,
) -> ModelId {
    let default = default_model();
    let Some(provider) = provider else {
        return default;
    };
    let Some(kind) = ProviderKind::resolve(provider, providers) else {
        return default;
    };
    if let Some(model) = kind.default_model() {
        return model;
    }
    let Some(definition) = providers.get(provider) else {
        return default;
    };
    match definition.kind() {
        ProviderDefinitionKind::BuiltIn { default_model } => default_model.clone(),
        ProviderDefinitionKind::Configured { .. } => definition
            .model_names(names)
            .first()
            .map(|model| ModelId::from_legacy(provider.clone(), model))
            .unwrap_or(default),
    }
}

fn default_mode() -> String {
    CODE_MODE_ID.to_string()
}

pub(crate) fn default_file_reference_git_timeout_ms() -> u64 {
    DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS
}

fn removed_config_key_error(key: &str) -> ConfigError {
    match key {
        "api_key" => ConfigError::Validation(
            "config key 'api_key' has been removed; store provider credentials with `miso auth openai`, `miso auth openrouter`, or environment variables instead"
                .to_string(),
        ),
        "endpoint" => ConfigError::Validation(
            "config key 'endpoint' has been removed; set the base URL with `[openai] url` or a `[providers.<name>]` entry instead"
                .to_string(),
        ),
        _ => ConfigError::Validation(format!("unsupported config key '{key}'")),
    }
}

/// A load's results: the effective `Config`, the file's values apart from env overrides and the
/// overrides that were in force.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub config: Config,
    pub saved: SavedDefaults,
    pub env_locks: std::collections::BTreeMap<SettingKey, EnvLock>,
}

impl Config {
    pub fn load_from<P: AsRef<Path>>(
        path: P,
        model_names: &ModelNames,
    ) -> Result<Self, ConfigError> {
        Self::load_from_env(path, |key| std::env::var(key).ok(), model_names)
    }

    /// `load_from` with an injectable environment, so env precedence can be
    /// tested without touching the process environment.
    fn load_from_env<P, F>(
        path: P,
        get_env: F,
        model_names: &ModelNames,
    ) -> Result<Self, ConfigError>
    where
        P: AsRef<Path>,
        F: FnMut(&str) -> Option<String>,
    {
        Self::load_with_state_from_env(path, get_env, model_names).map(|loaded| loaded.config)
    }

    /// Loads the effective config together with the Saved Defaults and Env Locks.
    /// `model_names` are the models.dev names read once at startup.
    pub fn load_with_state_from<P: AsRef<Path>>(
        path: P,
        model_names: &ModelNames,
    ) -> Result<LoadedConfig, ConfigError> {
        Self::load_with_state_from_env(path, |key| std::env::var(key).ok(), model_names)
    }

    /// `load_with_state_from` with an injectable environment and model names.
    fn load_with_state_from_env<P, F>(
        path: P,
        mut get_env: F,
        model_names: &ModelNames,
    ) -> Result<LoadedConfig, ConfigError>
    where
        P: AsRef<Path>,
        F: FnMut(&str) -> Option<String>,
    {
        let path = path.as_ref();
        if !path.exists() {
            write_default_config(path)?;
        }
        let contents = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))?;
        let mut table = contents
            .parse::<toml::Table>()
            .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e.into()))?;
        reject_removed_keys(&table)?;
        // review-decision: `[keybinds]` has no RawConfig field and is parsed here, before
        // `parse_table` takes the table apart for an env override — serde turns a TryFrom error
        // into ConfigError::ParseError, but design.md (Config, API Design) makes a bad entry
        // ConfigError::Validation naming it, and plan T3 chose this. Reconsider if keybind errors
        // may be ParseError: then parse a `keybinds: Option<toml::Table>` RawConfig field in
        // TryFrom and delete parse_keybinds.
        let keymap = parse_keybinds(table.get("keybinds"))?;
        let file_providers =
            ProviderTable::parse(table.get("providers").and_then(toml::Value::as_table))
                .unwrap_or_else(|_| ProviderTable::built_in());
        let mcp = mcp::parse(table.get("mcp"));
        let saved = SavedDefaults::from_file(&table, &file_providers, model_names);
        let mut config = Self::parse_table(path, &contents, &mut table, &mut get_env, model_names)?;
        config.keymap = keymap;
        config.mcp = mcp;
        config.apply_env_overrides_from(&mut get_env)?;
        config.validate()?;
        let env_locks = settings::env_locks(
            &config.model,
            config.reasoning_effort,
            &config.log_level,
            get_env,
        );
        Ok(LoadedConfig {
            config,
            saved,
            env_locks,
        })
    }

    /// Parses the typed config. `MISO_PROVIDER` and `MISO_MODEL` are applied
    /// to the raw table first, so the file's `provider` key is still known
    /// when the `ModelId` is built: a known provider (file or env) pairs with
    /// the model as the legacy two-key form, otherwise the model is parsed as
    /// `<provider>/<model>`. An env provider also replaces an unsupported one
    /// in the file, and an invalid env value is a validation error.
    fn parse_table<F>(
        path: &Path,
        contents: &str,
        table: &mut toml::Table,
        mut get_env: F,
        model_names: &ModelNames,
    ) -> Result<Config, ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let parse_error =
            |e: toml::de::Error| ConfigError::ParseError(path.to_path_buf(), e.into());
        let custom_error = |message: String| -> ConfigError {
            let error: toml::de::Error = serde::de::Error::custom(message);
            ConfigError::ParseError(path.to_path_buf(), error.into())
        };
        let env_provider = get_env("MISO_PROVIDER");
        let env_model = get_env("MISO_MODEL");
        let raw: RawConfig = if env_provider.is_none() && env_model.is_none() {
            // Parse the original text so errors keep their line/column spans.
            toml::from_str(contents).map_err(parse_error)?
        } else {
            if let Some(raw) = env_provider {
                let provider = known_env_provider(&raw, table).map_err(ConfigError::Validation)?;
                table.insert(
                    "provider".to_string(),
                    toml::Value::String(provider.to_string()),
                );
            }
            if let Some(model) = env_model {
                if model.trim().is_empty() {
                    return Err(ConfigError::Validation(
                        "model must not be empty".to_string(),
                    ));
                }
                table.insert("model".to_string(), toml::Value::String(model));
            }
            std::mem::take(table).try_into().map_err(parse_error)?
        };
        Config::try_from_raw(raw, model_names).map_err(custom_error)
    }

    fn apply_env_overrides_from<F>(&mut self, mut get_env: F) -> Result<(), ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        if let Some(theme) = get_env("MISO_THEME") {
            self.theme = theme;
        }
        if let Some(log_level) = get_env("MISO_LOG_LEVEL") {
            self.log_level = log_level;
        }
        if let Some(reasoning_effort) = get_env("MISO_REASONING_EFFORT") {
            self.reasoning_effort = Some(parse_effort(&reasoning_effort)?);
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.mode.trim().is_empty() {
            return Err(ConfigError::Validation(
                "mode must not be empty".to_string(),
            ));
        }

        if self.file_reference_git_timeout_ms == 0 {
            return Err(ConfigError::Validation(
                "file_reference_git_timeout_ms must be greater than zero".to_string(),
            ));
        }

        if self.agents.max_concurrent == 0 {
            return Err(ConfigError::Validation(
                "agents.max_concurrent must be greater than zero".to_string(),
            ));
        }

        if self.tools.limits.shell_default_timeout_ms > self.tools.limits.shell_max_timeout_ms {
            return Err(ConfigError::Validation(
                "tools.limits.shell_default_timeout_ms must not exceed tools.limits.shell_max_timeout_ms".into(),
            ));
        }
        Ok(())
    }

    /// Loads the configured Modes. A prompt file that cannot be read or is invalid is skipped and
    /// reported; only a `mode` naming a Mode that did not load fails.
    pub fn load_prompt_mode_registry(
        &self,
        config_path: &Path,
    ) -> Result<PromptModeRegistry, ConfigError> {
        let (configured, diagnostics) = load_prompt_modes(&prompt_dir(config_path));
        let registry =
            PromptModeRegistry::with_configured(configured).with_diagnostics(diagnostics);
        if registry.get(&self.mode).is_none() {
            let supported_modes: Vec<&str> = registry.modes().iter().map(PromptMode::id).collect();
            return Err(ConfigError::Validation(format!(
                "unsupported mode '{}'; configured modes: {}",
                self.mode,
                supported_modes.join(", ")
            )));
        }

        Ok(registry)
    }
}

/// Every direct `.md` file in `prompt_dir`, following symlinks like the personal `agents/`
/// directory: it is the user's own config, often managed from elsewhere.
fn load_prompt_modes(prompt_dir: &Path) -> (Vec<PromptMode>, Vec<PromptDiagnostic>) {
    let mut diagnostics = Vec::new();
    let entries = match fs::read_dir(prompt_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), diagnostics),
        Err(err) => {
            diagnostics.push(PromptDiagnostic {
                path: prompt_dir.to_path_buf(),
                message: err.to_string(),
            });
            return (Vec::new(), diagnostics);
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => paths.push(entry.path()),
            Err(err) => diagnostics.push(PromptDiagnostic {
                path: prompt_dir.to_path_buf(),
                message: err.to_string(),
            }),
        }
    }
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "md") && !path.is_dir());
    paths.sort();

    let mut modes = Vec::new();
    for path in paths {
        match load_prompt_mode(&path) {
            Ok(mode) => modes.push(mode),
            Err(message) => diagnostics.push(PromptDiagnostic { path, message }),
        }
    }
    (modes, diagnostics)
}

fn load_prompt_mode(path: &Path) -> Result<PromptMode, String> {
    let mode_id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .ok_or("prompt file must have a non-empty UTF-8 filename stem")?
        .to_string();
    let body = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let label = label_from_prompt_body(&body).unwrap_or_else(|| mode_id.clone());
    PromptMode::new(mode_id, label, body).map_err(|err| err.to_string())
}

fn prompt_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("prompts")
}

fn reject_removed_keys(table: &toml::Table) -> Result<(), ConfigError> {
    for key in ["api_key", "endpoint"] {
        if table.contains_key(key) {
            return Err(removed_config_key_error(key));
        }
    }
    if table.contains_key("modes") {
        return Err(ConfigError::Validation(
            "config key 'modes' has been removed; add custom Modes as Markdown files under `prompts/<mode-id>.md` instead"
                .to_string(),
        ));
    }
    Ok(())
}

fn parse_keybinds(value: Option<&toml::Value>) -> Result<crate::keymap::Keymap, ConfigError> {
    let table = match value {
        None => None,
        Some(value) => Some(
            value
                .as_table()
                .ok_or_else(|| ConfigError::Validation("keybinds must be a table".to_string()))?,
        ),
    };
    crate::keymap::Keymap::parse(table).map_err(|err| ConfigError::Validation(err.to_string()))
}

fn parse_effort(value: &str) -> Result<Effort, ConfigError> {
    let name = value.trim().to_ascii_lowercase();
    Effort::ALL
        .into_iter()
        .find(|effort| effort.as_str() == name)
        .ok_or_else(|| {
            ConfigError::Validation(format!(
                "unsupported reasoning effort '{value}'; supported values: low, medium, high"
            ))
        })
}

/// The environment variables that set the tracing filter, in the order they win.
pub(crate) const LOG_VARS: [&str; 2] = ["RUST_LOG", "MISO_LOG_LEVEL"];

/// The tracing filter in force and the environment variable that set it, if any: `RUST_LOG`
/// over `MISO_LOG_LEVEL` over the file's `log_level`.
pub fn effective_log_filter(
    file_level: &str,
    mut get_env: impl FnMut(&str) -> Option<String>,
) -> (String, Option<&'static str>) {
    LOG_VARS
        .into_iter()
        .find_map(|var| get_env(var).map(|value| (value, Some(var))))
        .unwrap_or_else(|| (file_level.to_owned(), None))
}

fn write_default_config(path: &Path) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::ReadError(parent.to_path_buf(), e))?;
    }
    fs::write(path, default_config_toml())
        .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))
}

pub(crate) fn default_config_toml() -> &'static str {
    concat!(
        "model = \"openrouter/deepseek/deepseek-v4.1-flash-1017\"\n",
        "mode = \"code\"\n",
        "theme = \"\"\n",
        "log_level = \"info\"\n",
        "file_reference_git_timeout_ms = 2000\n",
        "\n[agents]\n",
        "max_concurrent = 128\n",
        "\n[tools.limits]\n",
        "arguments_bytes = 1048576\n",
        "calls_per_turn = 4096\n",
        "concurrent_tools = 128\n",
        "edit_source_bytes = 10485760\n",
        "edit_result_bytes = 10485760\n",
        "skill_source_bytes = 51200\n",
        "materialization_output_bytes = 262144\n",
        "read_source_bytes = 10485760\n",
        "read_output_bytes = 51200\n",
        "read_lines = 2000\n",
        "read_line_chars = 2000\n",
        "write_content_bytes = 1048576\n",
        "shell_command_bytes = 4096\n",
        "shell_default_timeout_ms = 120000\n",
        "shell_max_timeout_ms = 600000\n",
        "shell_drain_timeout_ms = 2000\n",
        "shell_output_bytes = 4096\n",
        "shell_live_output_bytes = 2048\n",
        "shell_live_output_lines = 10\n",
        "progress_queue_capacity = 16\n",
        "progress_text_bytes = 2048\n",
        "progress_data_bytes = 16384\n",
        "scheduler_signal_capacity = 32\n",
        "projection_tool_output_chars = 24000\n"
    )
}

pub fn config_path() -> PathBuf {
    config_path_from(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn config_path_from(xdg_config_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    xdg_config_home
        .or_else(|| home.map(|home| home.join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("miso")
        .join("miso.toml")
}

/// Log file location: `$XDG_STATE_HOME/miso/miso.log`, else
/// `~/.local/state/miso/miso.log`, so launching from a repository never
/// leaves a log file inside it.
pub fn log_path() -> PathBuf {
    log_path_from(
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn log_path_from(xdg_state_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    crate::fs_private::state_dir_from(xdg_state_home, home).join("miso.log")
}

#[derive(Debug)]
pub enum ConfigError {
    ReadError(std::path::PathBuf, std::io::Error),
    WriteError(std::path::PathBuf, std::io::Error),
    ParseError(std::path::PathBuf, Box<dyn std::error::Error + Send + Sync>),
    Validation(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::ReadError(path, e) => {
                write!(f, "Failed to read config file {}: {}", path.display(), e)
            }
            ConfigError::WriteError(path, e) => {
                write!(f, "Failed to write config file {}: {}", path.display(), e)
            }
            ConfigError::ParseError(path, e) => {
                write!(f, "Failed to parse config file {}: {}", path.display(), e)
            }
            ConfigError::Validation(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests;
