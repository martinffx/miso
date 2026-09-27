use crate::agent::types::Effort;
use crate::prompt::{CODE_MODE_ID, PromptMode, PromptModeRegistry, label_from_prompt_body};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const OPENAI_OAUTH_PROVIDER: &str = "openai_oauth";
pub const OPENAI_API_KEY_PROVIDER: &str = "openai_api_key";
pub const OPENROUTER_PROVIDER: &str = "openrouter";
pub(crate) const LEGACY_OPENAI_PROVIDER: &str = "openai";
pub const DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS: u64 = 2_000;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolLimits {
    pub arguments_bytes: usize,
    pub calls_per_turn: usize,
    pub concurrent_tools: usize,
    pub edit_source_bytes: usize,
    pub edit_result_bytes: usize,
    pub skill_source_bytes: usize,
    pub materialization_output_bytes: usize,
    pub read_source_bytes: usize,
    pub read_output_bytes: usize,
    pub read_lines: usize,
    pub read_line_chars: usize,
    pub write_content_bytes: usize,
    pub shell_command_bytes: usize,
    pub shell_default_timeout_ms: usize,
    pub shell_max_timeout_ms: usize,
    pub shell_drain_timeout_ms: usize,
    pub shell_output_bytes: usize,
    pub shell_live_output_bytes: usize,
    pub shell_live_output_lines: usize,
    pub progress_queue_capacity: usize,
    pub progress_text_bytes: usize,
    pub progress_data_bytes: usize,
    pub scheduler_signal_capacity: usize,
    pub projection_tool_input_chars: usize,
    pub projection_tool_output_chars: usize,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            arguments_bytes: 1024 * 1024,
            calls_per_turn: 32,
            concurrent_tools: 128,
            edit_source_bytes: 10 * 1024 * 1024,
            edit_result_bytes: 10 * 1024 * 1024,
            skill_source_bytes: 51200,
            materialization_output_bytes: 262144,
            read_source_bytes: 10485760,
            read_output_bytes: 51200,
            read_lines: 2000,
            read_line_chars: 2000,
            write_content_bytes: 1048576,
            shell_command_bytes: 4096,
            shell_default_timeout_ms: 120000,
            shell_max_timeout_ms: 600000,
            shell_drain_timeout_ms: 2000,
            shell_output_bytes: 4096,
            shell_live_output_bytes: 2048,
            shell_live_output_lines: 10,
            progress_queue_capacity: 16,
            progress_text_bytes: 2048,
            progress_data_bytes: 16384,
            scheduler_signal_capacity: 32,
            projection_tool_input_chars: 8000,
            projection_tool_output_chars: 24000,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ToolsConfig {
    #[serde(default)]
    pub limits: ToolLimits,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentsConfig {
    pub max_concurrent: usize,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        Self { max_concurrent: 4 }
    }
}

pub(crate) const SUPPORTED_PROVIDERS: &[&str] = &[
    OPENAI_OAUTH_PROVIDER,
    OPENAI_API_KEY_PROVIDER,
    OPENROUTER_PROVIDER,
];

/// Static configuration read once at startup.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub theme: String,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub reasoning_effort: Option<Effort>,
    #[serde(default = "default_file_reference_git_timeout_ms")]
    pub file_reference_git_timeout_ms: u64,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub agents: AgentsConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: String::new(),
            log_level: default_log_level(),
            provider: default_provider(),
            model: default_model(),
            mode: default_mode(),
            reasoning_effort: None,
            file_reference_git_timeout_ms: default_file_reference_git_timeout_ms(),
            tools: ToolsConfig::default(),
            agents: AgentsConfig::default(),
        }
    }
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_provider() -> String {
    OPENAI_OAUTH_PROVIDER.to_string()
}

fn default_model() -> String {
    "openai/gpt-5.5".to_string()
}

fn default_mode() -> String {
    CODE_MODE_ID.to_string()
}

fn default_file_reference_git_timeout_ms() -> u64 {
    DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS
}

pub fn models_for_provider(provider: &str) -> &'static [&'static str] {
    match provider {
        OPENAI_OAUTH_PROVIDER | OPENAI_API_KEY_PROVIDER => &["openai/gpt-5.5"],
        OPENROUTER_PROVIDER => &["moonshotai/kimi-k2.6"],
        _ => &[],
    }
}

fn removed_config_key_error(key: &str) -> ConfigError {
    match key {
        "api_key" => ConfigError::Validation(
            "config key 'api_key' has been removed; store provider credentials with `miso auth openai`, `miso auth openrouter`, or environment variables instead"
                .to_string(),
        ),
        "endpoint" => ConfigError::Validation(
            "config key 'endpoint' has been removed; custom OpenAI endpoints are no longer supported"
                .to_string(),
        ),
        _ => ConfigError::Validation(format!("unsupported config key '{key}'")),
    }
}

impl Config {
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(config_path())
    }

    pub fn load_from<P: AsRef<Path>>(path: P) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        if !path.exists() {
            write_default_config(path)?;
        }
        let contents = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))?;
        reject_removed_keys_at_path(path, &contents)?;
        let config: Config = toml::from_str(&contents)
            .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e))?;
        if config.provider == LEGACY_OPENAI_PROVIDER {
            write_default_config(path)?;
            return Self::load_from(path);
        }
        let mut config = config;
        config.apply_env_overrides_from(|key| std::env::var(key).ok())?;
        config.validate()?;
        Ok(config)
    }

    fn apply_env_overrides_from<F>(&mut self, mut get_env: F) -> Result<(), ConfigError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        if let Some(provider) = get_env("MISO_PROVIDER") {
            self.provider = provider;
        }
        if let Some(model) = get_env("MISO_MODEL") {
            self.model = model;
        }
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
        if self.provider.trim().is_empty() {
            return Err(ConfigError::Validation(
                "provider must not be empty".to_string(),
            ));
        }

        if self.provider == LEGACY_OPENAI_PROVIDER {
            return Err(ConfigError::Validation(
                "unsupported provider 'openai'; use 'openai_oauth', 'openai_api_key', or 'openrouter'"
                    .to_string(),
            ));
        }

        if !SUPPORTED_PROVIDERS.contains(&self.provider.as_str()) {
            return Err(ConfigError::Validation(format!(
                "unsupported provider '{}'; supported providers: {}",
                self.provider,
                SUPPORTED_PROVIDERS.join(", ")
            )));
        }

        if self.model.trim().is_empty() {
            return Err(ConfigError::Validation(
                "model must not be empty".to_string(),
            ));
        }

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

        for (name, value) in [
            ("arguments_bytes", self.tools.limits.arguments_bytes),
            ("calls_per_turn", self.tools.limits.calls_per_turn),
            ("concurrent_tools", self.tools.limits.concurrent_tools),
            ("edit_source_bytes", self.tools.limits.edit_source_bytes),
            ("edit_result_bytes", self.tools.limits.edit_result_bytes),
            ("skill_source_bytes", self.tools.limits.skill_source_bytes),
            (
                "materialization_output_bytes",
                self.tools.limits.materialization_output_bytes,
            ),
            ("read_source_bytes", self.tools.limits.read_source_bytes),
            ("read_output_bytes", self.tools.limits.read_output_bytes),
            ("read_lines", self.tools.limits.read_lines),
            ("read_line_chars", self.tools.limits.read_line_chars),
            ("write_content_bytes", self.tools.limits.write_content_bytes),
            ("shell_command_bytes", self.tools.limits.shell_command_bytes),
            (
                "shell_default_timeout_ms",
                self.tools.limits.shell_default_timeout_ms,
            ),
            (
                "shell_max_timeout_ms",
                self.tools.limits.shell_max_timeout_ms,
            ),
            (
                "shell_drain_timeout_ms",
                self.tools.limits.shell_drain_timeout_ms,
            ),
            ("shell_output_bytes", self.tools.limits.shell_output_bytes),
            (
                "shell_live_output_bytes",
                self.tools.limits.shell_live_output_bytes,
            ),
            (
                "shell_live_output_lines",
                self.tools.limits.shell_live_output_lines,
            ),
            (
                "progress_queue_capacity",
                self.tools.limits.progress_queue_capacity,
            ),
            ("progress_text_bytes", self.tools.limits.progress_text_bytes),
            ("progress_data_bytes", self.tools.limits.progress_data_bytes),
            (
                "scheduler_signal_capacity",
                self.tools.limits.scheduler_signal_capacity,
            ),
            (
                "projection_tool_input_chars",
                self.tools.limits.projection_tool_input_chars,
            ),
            (
                "projection_tool_output_chars",
                self.tools.limits.projection_tool_output_chars,
            ),
        ] {
            if value == 0 {
                return Err(ConfigError::Validation(format!(
                    "tools.limits.{name} must be greater than zero"
                )));
            }
        }

        if self.tools.limits.shell_default_timeout_ms > self.tools.limits.shell_max_timeout_ms {
            return Err(ConfigError::Validation(
                "tools.limits.shell_default_timeout_ms must not exceed tools.limits.shell_max_timeout_ms".into(),
            ));
        }
        Ok(())
    }

    pub fn load_prompt_mode_registry(
        &self,
        config_path: &Path,
    ) -> Result<PromptModeRegistry, ConfigError> {
        let mut configured = Vec::new();
        for path in prompt_file_paths(config_path)? {
            let mode_id = mode_id_from_prompt_path(&path)?;
            let body = read_prompt_file(config_path, &mode_id, &path)?;
            let label = label_from_prompt_body(&body).unwrap_or_else(|| mode_id.clone());
            configured.push(
                PromptMode::new(mode_id, label, body)
                    .map_err(|err| ConfigError::Validation(err.to_string()))?,
            );
        }

        let registry = PromptModeRegistry::with_configured(configured);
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

fn prompt_file_paths(config_path: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let prompt_dir = prompt_dir(config_path);
    if !prompt_dir.exists() {
        return Ok(Vec::new());
    }

    let metadata = fs::symlink_metadata(&prompt_dir)
        .map_err(|err| ConfigError::PromptReadError(prompt_dir.clone(), err))?;
    if metadata.file_type().is_symlink() {
        return Err(ConfigError::Validation(format!(
            "prompt directory {} must not be a symlink",
            prompt_dir.display()
        )));
    }

    let mut paths = Vec::new();
    for entry in fs::read_dir(&prompt_dir)
        .map_err(|err| ConfigError::PromptReadError(prompt_dir.clone(), err))?
    {
        let path = entry
            .map_err(|err| ConfigError::PromptReadError(prompt_dir.clone(), err))?
            .path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("md") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn prompt_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("prompts")
}

fn mode_id_from_prompt_path(path: &Path) -> Result<String, ConfigError> {
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return Err(ConfigError::Validation(format!(
            "prompt file {} must have a UTF-8 filename stem",
            path.display()
        )));
    };

    if stem.trim().is_empty() {
        return Err(ConfigError::Validation(format!(
            "prompt file {} must not have an empty filename stem",
            path.display()
        )));
    }

    Ok(stem.to_string())
}

fn read_prompt_file(config_path: &Path, mode_id: &str, path: &Path) -> Result<String, ConfigError> {
    let prompt_dir = prompt_dir(config_path);
    let canonical_prompt_dir = prompt_dir
        .canonicalize()
        .map_err(|err| ConfigError::PromptReadError(prompt_dir, err))?;
    let canonical_path = path
        .canonicalize()
        .map_err(|err| ConfigError::PromptReadError(path.to_path_buf(), err))?;
    if !canonical_path.starts_with(canonical_prompt_dir) {
        return Err(ConfigError::Validation(format!(
            "prompt file for mode '{mode_id}' must stay within the prompts directory"
        )));
    }

    std::fs::read_to_string(canonical_path)
        .map_err(|err| ConfigError::PromptReadError(path.to_path_buf(), err))
}

fn reject_removed_keys_at_path(path: &Path, contents: &str) -> Result<(), ConfigError> {
    match contents.parse::<toml::Table>() {
        Ok(parsed) => {
            for key in ["api_key", "endpoint"] {
                if parsed.contains_key(key) {
                    return Err(removed_config_key_error(key));
                }
            }
            if parsed.contains_key("modes") {
                return Err(ConfigError::Validation(
                    "config key 'modes' has been removed; add custom Modes as Markdown files under `prompts/<mode-id>.md` instead"
                        .to_string(),
                ));
            }
            Ok(())
        }
        Err(err) => Err(ConfigError::ParseError(path.to_path_buf(), err)),
    }
}

fn parse_effort(value: &str) -> Result<Effort, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "low" => Ok(Effort::Low),
        "medium" => Ok(Effort::Medium),
        "high" => Ok(Effort::High),
        _ => Err(ConfigError::Validation(format!(
            "unsupported reasoning effort '{}'; supported values: low, medium, high",
            value
        ))),
    }
}

fn write_default_config(path: &Path) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::ReadError(parent.to_path_buf(), e))?;
    }
    fs::write(path, default_config_toml())
        .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))
}

fn default_config_toml() -> &'static str {
    concat!(
        "provider = \"openai_oauth\"\n",
        "model = \"openai/gpt-5.5\"\n",
        "mode = \"code\"\n",
        "theme = \"\"\n",
        "log_level = \"info\"\n",
        "file_reference_git_timeout_ms = 2000\n",
        "\n[agents]\n",
        "max_concurrent = 4\n",
        "\n[tools.limits]\n",
        "arguments_bytes = 1048576\n",
        "calls_per_turn = 32\n",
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
        "projection_tool_input_chars = 8000\n",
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

#[derive(Debug)]
pub enum ConfigError {
    ReadError(std::path::PathBuf, std::io::Error),
    PromptReadError(std::path::PathBuf, std::io::Error),
    ParseError(std::path::PathBuf, toml::de::Error),
    Validation(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::ReadError(path, e) => {
                write!(f, "Failed to read config file {}: {}", path.display(), e)
            }
            ConfigError::PromptReadError(path, e) => {
                write!(f, "Failed to read prompt file {}: {}", path.display(), e)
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
