//! The six settings the Config Panel edits: their Saved Defaults (the file's values, apart from
//! environment overrides) and the Env Locks that record which overrides are in force.

use super::{
    AgentsConfig, DEFAULT_MODEL, ModelId, ProviderKind, ToolLimits, default_log_level,
    default_mode, effective_log_filter, resolve_model,
};
use crate::agent::types::Effort;
use crate::identity::Same;
use std::collections::BTreeMap;
use std::num::{NonZeroU64, NonZeroUsize};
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
    GitTimeout,
    ToolLimit(ToolLimit),
    ShellRules,
    ReadRoots,
}

/// One field of `ToolLimits`, in the order the Config Panel groups them.
macro_rules! tool_limits {
    ($($variant:ident => $field:ident, $group:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum ToolLimit { $($variant),* }

        impl ToolLimit {
            pub const ALL: [ToolLimit; tool_limits!(@count $($variant)*)] = [$(Self::$variant),*];

            /// The `[tools.limits]` field name.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => stringify!($field)),* }
            }

            /// The Config Panel group: Read, Edit, Shell, Calls or Other.
            pub fn group(self) -> &'static str {
                match self { $(Self::$variant => $group),* }
            }
        }

        impl ToolLimits {
            pub fn get(&self, limit: ToolLimit) -> NonZeroUsize {
                match limit { $(ToolLimit::$variant => self.$field),* }
            }
        }
    };
    (@count) => { 0usize };
    (@count $head:ident $($tail:ident)*) => { 1usize + tool_limits!(@count $($tail)*) };
}

tool_limits! {
    ReadSourceBytes => read_source_bytes, "Read";
    ReadOutputBytes => read_output_bytes, "Read";
    ReadLines => read_lines, "Read";
    ReadLineChars => read_line_chars, "Read";
    EditSourceBytes => edit_source_bytes, "Edit";
    EditResultBytes => edit_result_bytes, "Edit";
    WriteContentBytes => write_content_bytes, "Edit";
    ShellCommandBytes => shell_command_bytes, "Shell";
    ShellDefaultTimeoutMs => shell_default_timeout_ms, "Shell";
    ShellMaxTimeoutMs => shell_max_timeout_ms, "Shell";
    ShellDrainTimeoutMs => shell_drain_timeout_ms, "Shell";
    ShellOutputBytes => shell_output_bytes, "Shell";
    ShellLiveOutputBytes => shell_live_output_bytes, "Shell";
    ShellLiveOutputLines => shell_live_output_lines, "Shell";
    ArgumentsBytes => arguments_bytes, "Calls";
    CallsPerTurn => calls_per_turn, "Calls";
    ConcurrentTools => concurrent_tools, "Calls";
    SkillSourceBytes => skill_source_bytes, "Other";
    MaterializationOutputBytes => materialization_output_bytes, "Other";
    ProgressQueueCapacity => progress_queue_capacity, "Other";
    ProgressTextBytes => progress_text_bytes, "Other";
    ProgressDataBytes => progress_data_bytes, "Other";
    SchedulerSignalCapacity => scheduler_signal_capacity, "Other";
    ProjectionToolOutputChars => projection_tool_output_chars, "Other";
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
            Self::GitTimeout => "file_reference_git_timeout_ms",
            Self::ToolLimit(limit) => return write!(f, "tools.limits.{}", limit.as_str()),
            Self::ShellRules => "permissions.shell",
            Self::ReadRoots => "permissions.read_roots",
        })
    }
}

impl SettingKey {
    /// Whether a change takes effect only after Miso restarts.
    pub fn applies_on_restart(self) -> bool {
        matches!(
            self,
            Self::LogLevel
                | Self::MaxConcurrentAgents
                | Self::GitTimeout
                | Self::ToolLimit(_)
                | Self::ShellRules
                | Self::ReadRoots
        )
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
    GitTimeout(NonZeroU64),
    ToolLimit(ToolLimit, NonZeroUsize),
    /// `[permissions] shell`, saved whole.
    ShellRules(Vec<String>),
    /// `[permissions] read_roots`, saved whole.
    ReadRoots(Vec<String>),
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
            Self::GitTimeout(_) => SettingKey::GitTimeout,
            Self::ToolLimit(limit, _) => SettingKey::ToolLimit(*limit),
            Self::ShellRules(_) => SettingKey::ShellRules,
            Self::ReadRoots(_) => SettingKey::ReadRoots,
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
    pub file_reference_git_timeout_ms: NonZeroU64,
    pub tool_limits: ToolLimits,
    pub shell_rules: Vec<String>,
    pub read_roots: Vec<String>,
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
        let strings = |key: &str| -> Vec<String> {
            table
                .get("permissions")
                .and_then(|permissions| permissions.get(key))
                .and_then(toml::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let git_timeout = table
            .get("file_reference_git_timeout_ms")
            .and_then(toml::Value::as_integer)
            .and_then(|n| u64::try_from(n).ok())
            .and_then(NonZeroU64::new);
        let tool_limits = table
            .get("tools")
            .and_then(|tools| tools.get("limits"))
            .and_then(|limits| limits.clone().try_into().ok())
            .unwrap_or_default();
        Self {
            theme: text("theme").unwrap_or_default().to_owned(),
            model,
            mode: text("mode").map_or_else(default_mode, str::to_owned),
            reasoning_effort: table
                .get("reasoning_effort")
                .and_then(|value| value.clone().try_into().ok()),
            log_level: text("log_level").map_or_else(default_log_level, str::to_owned),
            max_concurrent_agents: max_concurrent.unwrap_or_else(default_max_concurrent),
            file_reference_git_timeout_ms: git_timeout.unwrap_or_else(default_git_timeout),
            tool_limits,
            shell_rules: strings("shell"),
            read_roots: strings("read_roots"),
        }
    }
}

fn default_git_timeout() -> NonZeroU64 {
    NonZeroU64::new(super::default_file_reference_git_timeout_ms()).unwrap_or(NonZeroU64::MIN)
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
            file_reference_git_timeout_ms: default_git_timeout(),
            tool_limits: ToolLimits::default(),
            shell_rules: Vec::new(),
            read_roots: Vec::new(),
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
