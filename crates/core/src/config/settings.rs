//! The settings the Config Panel edits: their Saved Defaults (the file's values, apart from
//! environment overrides) and the Env Locks that record which overrides are in force.

use super::project_servers::ProjectServerDecisions;
use super::{
    AgentsConfig, Config, ConfigError, DirectoryTrust, LoadedConfig, ModelId, ModelNames,
    ProjectServerDecision, Projects, ProviderId, ProviderKind, ProviderTable, SandboxMode,
    ToolLimits, TrustKey, default_log_level, default_mode, effective_log_filter, resolve_model,
};
use crate::identity::Same;
use crate::mcp_permissions::ServerName;
use crate::types::Effort;
use crate::view_state::{CursorShape, CursorStyle, Verbosity};
use std::collections::{BTreeMap, HashSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::sync::Arc;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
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
    DecisionModel,
    AutoApproval,
    Fullscreen,
    Verbosity,
    Cursor,
    CursorBlink,
    FlushOnExit,
    SandboxMode,
    ProjectTrust,
    McpServers,
}

/// One field of `ToolLimits`, in the order the Config Panel groups them.
macro_rules! tool_limits {
    ($($variant:ident => $field:ident, $group:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[derive(serde::Serialize, serde::Deserialize)]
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
            Self::DecisionModel => "decision_model",
            Self::AutoApproval => "auto_approval",
            Self::Fullscreen => "fullscreen",
            Self::Verbosity => "verbosity",
            Self::Cursor => "cursor",
            Self::CursorBlink => "cursor_blink",
            Self::FlushOnExit => "flush_on_exit",
            Self::SandboxMode => "sandbox.mode",
            Self::ProjectTrust => "projects",
            Self::McpServers => "mcp.servers",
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
                | Self::Fullscreen
                | Self::Verbosity
                | Self::SandboxMode
                | Self::ProjectTrust
        )
    }
}

/// One change to a saved setting. Theme and log level stay strings: any tracing filter is a
/// valid `log_level` today.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    DecisionModel(Option<ModelId>),
    AutoApproval(bool),
    Fullscreen(bool),
    Verbosity(Verbosity),
    Cursor(CursorShape),
    CursorBlink(bool),
    FlushOnExit(bool),
    SandboxMode(SandboxMode),
    /// `[projects."<root>"] trust`: the Directory Trust decision for one Workspace Root.
    ProjectTrust(TrustKey, DirectoryTrust),
    /// `[projects."<root>"] mcp_json`: the Project Server Decision for one Workspace Root. It
    /// shares `SettingKey::ProjectTrust`, as both write the root's `[projects]` entry.
    ProjectServers(TrustKey, ProjectServerDecision),
    /// `[mcp.servers.<name>] enabled`: `false` is written, `true` replaces a written `false`.
    McpServerEnabled(ServerName, bool),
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
            Self::DecisionModel(_) => SettingKey::DecisionModel,
            Self::AutoApproval(_) => SettingKey::AutoApproval,
            Self::Fullscreen(_) => SettingKey::Fullscreen,
            Self::Verbosity(_) => SettingKey::Verbosity,
            Self::Cursor(_) => SettingKey::Cursor,
            Self::CursorBlink(_) => SettingKey::CursorBlink,
            Self::FlushOnExit(_) => SettingKey::FlushOnExit,
            Self::SandboxMode(_) => SettingKey::SandboxMode,
            Self::ProjectTrust(..) | Self::ProjectServers(..) => SettingKey::ProjectTrust,
            Self::McpServerEnabled(..) => SettingKey::McpServers,
        }
    }
}

/// The Saved Defaults: what `miso.toml` holds, before any environment override.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    pub decision_model: Option<ModelId>,
    /// Missing means `false`, so a Client still reads the Snapshot of a Daemon built before it.
    #[serde(default)]
    pub auto_approval: bool,
    /// Missing in an older Daemon's state, which then reads as on.
    #[serde(default = "default_fullscreen")]
    pub fullscreen: bool,
    /// Older Daemons omit the starting level.
    #[serde(default)]
    pub verbosity: Verbosity,
    /// Older Daemons omit it.
    #[serde(default)]
    pub cursor: CursorStyle,
    /// Whether quitting Fullscreen Mode prints the transcript. Missing in an older Daemon's state.
    #[serde(default)]
    pub flush_on_exit: bool,
    pub sandbox_mode: SandboxMode,
    /// The Directory Trust decisions; absent in an older Daemon's state.
    #[serde(default)]
    pub projects: Projects,
    /// The Project Server Decisions; absent in an older Daemon's state.
    #[serde(default)]
    pub project_servers: ProjectServerDecisions,
    /// The `miso.toml` servers that are off: the only record that one is. A server is off when its
    /// entry says `enabled = false`, or when it was off in the config published before and the
    /// file has no valid entry for it. Absent in an older Daemon's state.
    #[serde(default)]
    pub disabled_servers: HashSet<ServerName>,
}

impl SavedDefaults {
    /// Reads the file at `path` as `from_file` does, and keeps off the servers of `off` that it
    /// has no valid entry for. It never creates the file.
    pub fn read(
        path: &Path,
        providers: &ProviderTable,
        model_names: &ModelNames,
        off: &HashSet<ServerName>,
    ) -> Result<Self, ConfigError> {
        let contents = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))?;
        let table = contents
            .parse::<toml::Table>()
            .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e.into()))?;
        Ok(Self::from_file(&table, providers, model_names).keeping_off(&table, off))
    }

    /// Adds the names of `off` that `table` has no valid entry for. A deleted or broken entry says
    /// nothing, so a server that was off stays off until it is enabled; one with a valid entry
    /// follows the entry.
    pub(super) fn keeping_off(mut self, table: &toml::Table, off: &HashSet<ServerName>) -> Self {
        let defined = super::mcp::parse(table.get("mcp")).servers;
        self.disabled_servers.extend(
            off.iter()
                .filter(|name| defined.iter().all(|server| server.name != **name))
                .cloned(),
        );
        self
    }

    /// Reads the file's values leniently: a value that is missing or unsupported falls back to
    /// its default, because an environment override may be what makes the config load at all.
    /// `Config` validation still rejects what the effective config cannot use.
    ///
    /// `providers` is the Provider Table the running process built from, so a saved `model` whose
    /// profile is neither in it nor `claude-agent` falls back to the default instead of one the
    /// daemon cannot open.
    pub(super) fn from_file(
        table: &toml::Table,
        providers: &ProviderTable,
        model_names: &ModelNames,
    ) -> Self {
        let text = |key: &str| table.get(key).and_then(toml::Value::as_str);
        let provider = text("provider").and_then(|raw| ProviderId::from_spelling(raw).ok());
        let model = text("model")
            .and_then(|model| {
                resolve_model(provider.clone(), super::default_provider(), model).ok()
            })
            .filter(|model| ProviderKind::resolve(&model.provider(), providers).is_some())
            .unwrap_or_else(|| super::default_model_for(provider.as_ref(), providers, model_names));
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
        let decision_model = text("decision_model").and_then(|raw| raw.parse::<ModelId>().ok());
        let auto_approval = table
            .get("auto_approval")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let fullscreen = table
            .get("fullscreen")
            .and_then(toml::Value::as_bool)
            .unwrap_or_else(default_fullscreen);
        let flush_on_exit = table
            .get("flush_on_exit")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let sandbox_mode = SandboxMode::lenient(super::sandbox::raw_mode(table));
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
            decision_model,
            auto_approval,
            fullscreen,
            verbosity: table
                .get("verbosity")
                .and_then(|value| super::read_verbosity(value.clone()).ok())
                .unwrap_or_default(),
            cursor: CursorStyle {
                shape: table
                    .get("cursor")
                    .and_then(|value| read_cursor_shape(value.clone()).ok())
                    .unwrap_or_default(),
                blink: table
                    .get("cursor_blink")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or_else(default_cursor_blink),
            },
            flush_on_exit,
            sandbox_mode,
            projects: super::trust::projects_from_file(table),
            project_servers: super::project_servers::decisions_from_file(table),
            disabled_servers: super::mcp::disabled(table.get("mcp")),
        }
    }
}

/// Whether fullscreen is on when nothing says.
pub(super) fn default_fullscreen() -> bool {
    true
}

/// Whether the cursor blinks when nothing says.
pub(super) fn default_cursor_blink() -> bool {
    CursorStyle::default().blink
}

/// TOML also accepts tables for enum variants. This setting takes only a string.
pub(super) fn read_cursor_shape<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<CursorShape, D::Error> {
    use serde::Deserialize;
    let name = String::deserialize(input)
        .map_err(|_| serde::de::Error::custom("cursor must be block, bar or underline"))?;
    CursorShape::deserialize(serde::de::value::StringDeserializer::new(name))
}

fn default_git_timeout() -> NonZeroU64 {
    NonZeroU64::new(super::default_file_reference_git_timeout_ms()).unwrap_or(NonZeroU64::MIN)
}

fn default_max_concurrent() -> NonZeroUsize {
    NonZeroUsize::new(AgentsConfig::default().max_concurrent).unwrap_or(NonZeroUsize::MIN)
}

/// An environment variable overriding a setting, with the effective value it sets.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EnvLock {
    pub var: &'static str,
    pub value: String,
}

/// The config as published to the UI: Saved Defaults, the overrides that lock rows, and the
/// outcome of the last save.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigState {
    pub saved: Arc<SavedDefaults>,
    #[serde(with = "wire::env_locks")]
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

impl ConfigState {
    // review-decision: effective_model and effective_reasoning_effort parse the Env Lock's text
    // back — an Env Lock keeps its value as text for display and the wire, and env_locks wrote that
    // text from the typed effective value, so it round-trips; a lock that does not parse falls back
    // to the Saved Default. Reconsider if EnvLock carries a typed value.
    /// The model a new root starts from when none is stored: the Env Lock's, else the Saved
    /// Default.
    pub fn effective_model(&self) -> ModelId {
        self.env_locks
            .get(&SettingKey::Model)
            .and_then(|lock| lock.value.parse().ok())
            .unwrap_or_else(|| self.saved.model.clone())
    }

    /// The reasoning effort a new root starts from: the Env Lock's, else the Saved Default.
    pub fn effective_reasoning_effort(&self) -> Option<Effort> {
        match self.env_locks.get(&SettingKey::ReasoningEffort) {
            Some(lock) => Effort::ALL
                .into_iter()
                .find(|effort| effort.as_str() == lock.value)
                .or(self.saved.reasoning_effort),
            None => self.saved.reasoning_effort,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ConfigState {
    /// Default Saved Defaults for tests, saving to `path`.
    pub fn for_test(env_locks: BTreeMap<SettingKey, EnvLock>, path: &Path) -> Self {
        Self::for_test_on(super::Config::default().model, env_locks, path)
    }

    /// Like `for_test`, with `model` as the saved model.
    pub fn for_test_on(
        model: ModelId,
        env_locks: BTreeMap<SettingKey, EnvLock>,
        path: &Path,
    ) -> Self {
        let saved = SavedDefaults {
            theme: "default".into(),
            model,
            mode: "code".into(),
            reasoning_effort: None,
            log_level: "info".into(),
            max_concurrent_agents: default_max_concurrent(),
            file_reference_git_timeout_ms: default_git_timeout(),
            tool_limits: ToolLimits::default(),
            shell_rules: Vec::new(),
            read_roots: Vec::new(),
            decision_model: None,
            auto_approval: false,
            fullscreen: default_fullscreen(),
            verbosity: Verbosity::default(),
            cursor: CursorStyle::default(),
            flush_on_exit: false,
            sandbox_mode: SandboxMode::default(),
            projects: Projects::new(),
            project_servers: ProjectServerDecisions::new(),
            disabled_servers: HashSet::new(),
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

const THEME_VAR: &str = "MISO_THEME";
const MODEL_VARS: [&str; 2] = ["MISO_PROVIDER", "MISO_MODEL"];
const EFFORT_VAR: &str = "MISO_REASONING_EFFORT";

impl LoadedConfig {
    /// Parses the config file's `contents`: every check a load makes on its text.
    /// `mode` is checked later, against the prompt files. `path` only names the file in errors.
    pub(super) fn parse<F>(
        path: &Path,
        contents: &str,
        mut get_env: F,
        model_names: &ModelNames,
    ) -> Result<Self, ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let mut table = contents
            .parse::<toml::Table>()
            .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e.into()))?;
        super::reject_removed_keys(&table)?;
        // review-decision: `[keybinds]` has no RawConfig field and is parsed here, before
        // `parse_table` takes the table apart for an env override — serde turns a TryFrom error
        // into ConfigError::ParseError, but design.md (Config, API Design) makes a bad entry
        // ConfigError::Validation naming it, and plan T3 chose this. Reconsider if keybind errors
        // may be ParseError: then parse a `keybinds: Option<toml::Table>` RawConfig field in
        // TryFrom and delete parse_keybinds.
        let keymap = super::parse_keybinds(table.get("keybinds"))?;
        let file_providers =
            ProviderTable::parse(table.get("providers").and_then(toml::Value::as_table))
                .unwrap_or_else(|_| ProviderTable::built_in());
        let mcp = super::mcp::parse(table.get("mcp"));
        let saved = SavedDefaults::from_file(&table, &file_providers, model_names);
        let warnings = super::sandbox::unknown_mode_warning(&table)
            .into_iter()
            .chain(super::unknown_keys::warnings(&table))
            .collect();
        let mut config =
            Config::parse_table(path, contents, &mut table, &mut get_env, model_names)?;
        config.keymap = keymap;
        config.mcp = mcp;
        config.apply_env_overrides_from(&mut get_env)?;
        config.validate()?;
        let env_locks = env_locks(
            &config.model,
            config.reasoning_effort,
            &config.log_level,
            get_env,
        );
        Ok(Self {
            config,
            saved,
            env_locks,
            warnings,
        })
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
    lock(SettingKey::Theme, THEME_VAR, get_env(THEME_VAR));
    for var in MODEL_VARS {
        let value = get_env(var).map(|_| effective_model.to_string());
        lock(SettingKey::Model, var, value);
    }
    let (filter, set_by) = effective_log_filter(log_level, &mut get_env);
    if let Some(var) = set_by {
        lock(SettingKey::LogLevel, var, Some(filter));
    }
    let effort = get_env(EFFORT_VAR).and(effective_effort);
    lock(
        SettingKey::ReasoningEffort,
        EFFORT_VAR,
        effort.map(|effort| effort.as_str().to_owned()),
    );
    locks
}

/// Serde for the parts of the config the wire cannot carry as derived.
mod wire {
    use super::{EFFORT_VAR, MODEL_VARS, THEME_VAR};

    /// An Env Lock names its variable by a static string, so the wire parses the name against the
    /// variables the Agent sets and refuses any other.
    #[derive(serde::Deserialize)]
    struct RawEnvLock {
        var: String,
        value: String,
    }

    impl<'de> serde::Deserialize<'de> for super::EnvLock {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let raw = <RawEnvLock as serde::Deserialize>::deserialize(deserializer)?;
            let known = [THEME_VAR, EFFORT_VAR]
                .into_iter()
                .chain(crate::config::LOG_VARS)
                .chain(MODEL_VARS);
            let var = known
                .into_iter()
                .find(|known| *known == raw.var)
                .ok_or_else(|| {
                    serde::de::Error::custom(format!("unknown env var `{}`", raw.var))
                })?;
            Ok(Self {
                var,
                value: raw.value,
            })
        }
    }

    /// JSON object keys must be strings and a `SettingKey` is not always one, so the locks travel
    /// as a list of pairs.
    pub(super) mod env_locks {
        use super::super::{EnvLock, SettingKey};
        use serde::Deserialize;
        use std::collections::BTreeMap;
        use std::sync::Arc;

        pub(crate) fn serialize<S: serde::Serializer>(
            locks: &Arc<BTreeMap<SettingKey, EnvLock>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(locks.iter())
        }

        pub(crate) fn deserialize<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Arc<BTreeMap<SettingKey, EnvLock>>, D::Error> {
            Vec::<(SettingKey, EnvLock)>::deserialize(deserializer)
                .map(|pairs| Arc::new(pairs.into_iter().collect()))
        }
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use serde::{Serialize, de::DeserializeOwned};
    use std::fmt::Debug;

    fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T) {
        let wire = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<T>(&wire).unwrap(), value, "{wire}");
    }

    #[test]
    fn settings_round_trip() {
        let nz = NonZeroUsize::new(4).unwrap();
        for setting in [
            Setting::Theme("dracula".into()),
            Setting::Model(super::super::default_model()),
            Setting::Mode("plan".into()),
            Setting::ReasoningEffort(Some(Effort::High)),
            Setting::ReasoningEffort(None),
            Setting::LogLevel("debug".into()),
            Setting::MaxConcurrentAgents(nz),
            Setting::GitTimeout(NonZeroU64::new(500).unwrap()),
            Setting::ToolLimit(ToolLimit::ReadLines, nz),
            Setting::ShellRules(vec!["ls *".into()]),
            Setting::ReadRoots(vec!["/tmp".into()]),
            Setting::DecisionModel(Some(super::super::default_model())),
            Setting::DecisionModel(None),
            Setting::AutoApproval(true),
            Setting::AutoApproval(false),
            Setting::Fullscreen(true),
            Setting::Verbosity(Verbosity::Verbose),
            Setting::Cursor(CursorShape::Bar),
            Setting::CursorBlink(false),
            Setting::SandboxMode(SandboxMode::Off),
            Setting::ProjectTrust(
                TrustKey::new(Path::new("/work/app")).unwrap(),
                DirectoryTrust::Trusted,
            ),
            Setting::McpServerEnabled("docs".to_owned().try_into().unwrap(), false),
            Setting::ProjectServers(
                TrustKey::new(Path::new("/work/app")).unwrap(),
                super::super::ProjectServerDecision {
                    answer: super::super::ServerAnswer::Approved,
                    hash: super::super::FileHash::of(b"{}"),
                },
            ),
        ] {
            round_trip(setting);
        }
    }

    #[test]
    fn config_state_round_trips_with_locks_and_a_save_error() {
        let locks = BTreeMap::from([
            (
                SettingKey::Theme,
                EnvLock {
                    var: "MISO_THEME",
                    value: "dracula".into(),
                },
            ),
            (
                SettingKey::ToolLimit(ToolLimit::ReadLines),
                EnvLock {
                    var: "RUST_LOG",
                    value: "debug".into(),
                },
            ),
        ]);
        let mut state = ConfigState::for_test(locks, Path::new("/tmp/miso.toml"));
        state.save_error = Some(Arc::new((SettingKey::Mode, "read-only".into())));
        round_trip(state);
    }

    #[test]
    fn an_unknown_setting_is_rejected() {
        assert!(serde_json::from_str::<Setting>(r#"{"Volume":11}"#).is_err());
    }

    #[test]
    fn an_unknown_setting_key_is_rejected() {
        assert!(serde_json::from_str::<SettingKey>(r#""Volume""#).is_err());
    }

    #[test]
    fn a_lock_for_a_variable_the_agent_never_sets_is_rejected() {
        assert!(serde_json::from_str::<EnvLock>(r#"{"var":"HOME","value":"x"}"#).is_err());
    }

    #[test]
    fn every_lock_the_agent_can_record_parses_back() {
        let locks = env_locks(
            &super::super::default_model(),
            Some(Effort::High),
            "info",
            |_| Some("set".to_owned()),
        );
        round_trip(locks.values().cloned().collect::<Vec<_>>());
        let locked_vars: Vec<_> = locks.values().map(|lock| lock.var).collect();
        assert!(locked_vars.contains(&"RUST_LOG"));
    }

    #[test]
    fn the_miso_log_level_lock_parses_back() {
        let locks = env_locks(&super::super::default_model(), None, "info", |var| {
            (var == "MISO_LOG_LEVEL").then(|| "debug".to_owned())
        });
        let lock = locks
            .get(&SettingKey::LogLevel)
            .expect("the log level is locked");
        assert_eq!(lock.var, "MISO_LOG_LEVEL");
        round_trip(lock.clone());
    }
}
