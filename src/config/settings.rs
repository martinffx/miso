//! The six settings the Config Panel edits: their Saved Defaults (the file's values, apart from
//! environment overrides) and the Env Locks that record which overrides are in force.

use super::{
    AgentsConfig, DEFAULT_MODEL, ModelId, ProviderKind, default_log_level, default_mode,
    effective_log_filter, resolve_model,
};
use crate::agent::types::Effort;
use crate::identity::Same;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SettingKey {
    Theme,
    Model,
    Mode,
    ReasoningEffort,
    LogLevel,
    MaxConcurrentAgents,
}

impl std::fmt::Display for SettingKey {
    /// The `miso.toml` key name.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Theme => "theme",
            Self::Model => "model",
            Self::Mode => "mode",
            Self::ReasoningEffort => "reasoning_effort",
            Self::LogLevel => "log_level",
            Self::MaxConcurrentAgents => "agents.max_concurrent",
        })
    }
}

impl SettingKey {
    /// Whether a change takes effect only after Miso restarts.
    pub fn applies_on_restart(self) -> bool {
        matches!(self, Self::LogLevel | Self::MaxConcurrentAgents)
    }
}

/// One change to a saved setting. Theme and log level stay strings: any tracing filter is a
/// valid `log_level` today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Theme(String),
    Model(ModelId),
    Mode(String),
    ReasoningEffort(Option<Effort>),
    LogLevel(String),
    MaxConcurrentAgents(NonZeroUsize),
}

impl Setting {
    pub fn key(&self) -> SettingKey {
        match self {
            Self::Theme(_) => SettingKey::Theme,
            Self::Model(_) => SettingKey::Model,
            Self::Mode(_) => SettingKey::Mode,
            Self::ReasoningEffort(_) => SettingKey::ReasoningEffort,
            Self::LogLevel(_) => SettingKey::LogLevel,
            Self::MaxConcurrentAgents(_) => SettingKey::MaxConcurrentAgents,
        }
    }
}

/// The Saved Defaults: what `miso.toml` holds, before any environment override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDefaults {
    pub theme: String,
    pub model: ModelId,
    pub mode: String,
    pub reasoning_effort: Option<Effort>,
    pub log_level: String,
    pub max_concurrent_agents: NonZeroUsize,
}

impl SavedDefaults {
    /// Reads the file's values leniently: a value that is missing or unsupported falls back to
    /// its default, because an environment override may be what makes the config load at all.
    /// `Config` validation still rejects what the effective config cannot use.
    pub(super) fn from_file(table: &toml::Table) -> Self {
        let text = |key: &str| table.get(key).and_then(toml::Value::as_str);
        let provider = text("provider").and_then(|raw| ProviderKind::parse(raw).ok());
        let model = resolve_model(
            provider,
            ProviderKind::default(),
            text("model").unwrap_or(DEFAULT_MODEL),
        )
        .unwrap_or_else(|_| super::default_model());
        let max_concurrent = table
            .get("agents")
            .and_then(|agents| agents.get("max_concurrent"))
            .and_then(toml::Value::as_integer)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(NonZeroUsize::new);
        Self {
            theme: text("theme").unwrap_or_default().to_owned(),
            model,
            mode: text("mode").map_or_else(default_mode, str::to_owned),
            reasoning_effort: table
                .get("reasoning_effort")
                .and_then(|value| value.clone().try_into().ok()),
            log_level: text("log_level").map_or_else(default_log_level, str::to_owned),
            max_concurrent_agents: max_concurrent.unwrap_or_else(default_max_concurrent),
        }
    }
}

fn default_max_concurrent() -> NonZeroUsize {
    NonZeroUsize::new(AgentsConfig::default().max_concurrent).unwrap_or(NonZeroUsize::MIN)
}

/// An environment variable overriding a setting, with the effective value it sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvLock {
    pub var: &'static str,
    pub value: String,
}

/// The config as published to the UI: Saved Defaults, the overrides that lock rows, and the
/// outcome of the last save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigState {
    pub saved: Arc<SavedDefaults>,
    pub env_locks: Arc<BTreeMap<SettingKey, EnvLock>>,
    pub path: Arc<Path>,
    pub save_error: Option<Arc<(SettingKey, String)>>,
}

impl ConfigState {
    pub fn new(
        saved: SavedDefaults,
        env_locks: BTreeMap<SettingKey, EnvLock>,
        path: &Path,
    ) -> Self {
        Self {
            saved: Arc::new(saved),
            env_locks: Arc::new(env_locks),
            path: Arc::from(path),
            save_error: None,
        }
    }
}

#[cfg(test)]
impl ConfigState {
    /// Default Saved Defaults for tests, saving to `path`.
    pub(crate) fn for_test(env_locks: BTreeMap<SettingKey, EnvLock>, path: &Path) -> Self {
        let saved = SavedDefaults {
            theme: "default".into(),
            model: super::Config::default().model,
            mode: "code".into(),
            reasoning_effort: None,
            log_level: "info".into(),
            max_concurrent_agents: default_max_concurrent(),
        };
        Self::new(saved, env_locks, path)
    }
}

impl Same for ConfigState {
    fn same(&self, other: &Self) -> bool {
        self.saved.same(&other.saved)
            && self.env_locks.same(&other.env_locks)
            && self.path.same(&other.path)
            && self.save_error.same(&other.save_error)
    }
}

/// Records each environment override that is set. `RUST_LOG` wins over `MISO_LOG_LEVEL`, as it
/// does when tracing starts; `MISO_MODEL` is shown ahead of `MISO_PROVIDER`.
pub(super) fn env_locks(
    effective_model: &ModelId,
    effective_effort: Option<Effort>,
    log_level: &str,
    mut get_env: impl FnMut(&str) -> Option<String>,
) -> BTreeMap<SettingKey, EnvLock> {
    let mut locks = BTreeMap::new();
    let mut lock = |key, var: &'static str, value: Option<String>| {
        if let Some(value) = value {
            locks.insert(key, EnvLock { var, value });
        }
    };
    lock(SettingKey::Theme, "MISO_THEME", get_env("MISO_THEME"));
    for var in ["MISO_PROVIDER", "MISO_MODEL"] {
        let value = get_env(var).map(|_| effective_model.to_string());
        lock(SettingKey::Model, var, value);
    }
    let (filter, set_by) = effective_log_filter(log_level, &mut get_env);
    if let Some(var) = set_by {
        lock(SettingKey::LogLevel, var, Some(filter));
    }
    let effort = get_env("MISO_REASONING_EFFORT").and(effective_effort);
    lock(
        SettingKey::ReasoningEffort,
        "MISO_REASONING_EFFORT",
        effort.map(|effort| effort.as_str().to_owned()),
    );
    locks
}
