use crate::agent::types::Effort;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

/// Static configuration read once at startup.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Config {
    // UI fields
    #[serde(default)]
    pub theme: String,
    #[serde(default = "default_log_level")]
    pub log_level: String,

    // Agent loop fields
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub providers: ProvidersConfig,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: Option<Effort>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq, Default)]
pub struct ProvidersConfig {
    #[serde(default)]
    pub openai: ProviderConfig,
    #[serde(default)]
    pub openrouter: ProviderConfig,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq, Default)]
pub struct ProviderConfig {
    #[serde(default)]
    pub auth: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: String::new(),
            log_level: default_log_level(),
            provider: default_provider(),
            providers: ProvidersConfig {
                openai: ProviderConfig {
                    auth: "oauth".to_string(),
                },
                openrouter: ProviderConfig {
                    auth: "api_key".to_string(),
                },
            },
            api_key: String::new(),
            endpoint: None,
            model: default_model(),
            reasoning_effort: None,
        }
    }
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_provider() -> String {
    "openai".to_string()
}

    fn default_model() -> String {
    "openai/gpt-5.5".to_string()
}

impl Config {
    /// Load config from the platform-specific config directory.
    /// Creates the default config file if missing, then loads it.
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(config_path())
    }

    /// Load config from an explicit TOML file path.
    /// If the file doesn't exist, creates it with default contents first.
    pub fn load_from<P: AsRef<Path>>(path: P) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        if !path.exists() {
            write_default_config(path)?;
        }
        let contents = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))?;
        let config: Config = toml::from_str(&contents)
            .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e))?;
        Ok(config)
    }
}

fn write_default_config(path: &Path) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConfigError::ReadError(parent.to_path_buf(), e))?;
    }
    fs::write(path, default_config_toml()).map_err(|e| ConfigError::ReadError(path.to_path_buf(), e))
}

fn default_config_toml() -> &'static str {
    concat!(
        "provider = \"openai\"\n",
        "model = \"openai/gpt-5.5\"\n",
        "theme = \"\"\n",
        "log_level = \"info\"\n\n",
        "[providers.openai]\n",
        "auth = \"oauth\"\n\n",
        "[providers.openrouter]\n",
        "auth = \"api_key\"\n"
    )
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("miso")
        .join("config.toml")
}

#[derive(Debug)]
pub enum ConfigError {
    ReadError(std::path::PathBuf, std::io::Error),
    ParseError(std::path::PathBuf, toml::de::Error),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::ReadError(path, e) => {
                write!(f, "Failed to read config file {}: {}", path.display(), e)
            }
            ConfigError::ParseError(path, e) => {
                write!(f, "Failed to parse config file {}: {}", path.display(), e)
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn default_config_has_all_sensible_defaults() {
        let config = Config::default();
        assert_eq!(config.theme, "");
        assert_eq!(config.log_level, "info");
        assert_eq!(config.provider, "openai");
        assert_eq!(config.providers.openai.auth, "oauth");
        assert_eq!(config.providers.openrouter.auth, "api_key");
        assert_eq!(config.api_key, "");
        assert_eq!(config.endpoint, None);
        assert_eq!(config.model, "openai/gpt-5.5");
        assert_eq!(config.reasoning_effort, None);
    }

    #[test]
    fn load_from_missing_file_returns_defaults() {
        let tempdir = tempfile::tempdir().unwrap();
        let path = tempdir.path().join("config.toml");

        let config = Config::load_from(&path).unwrap();

        assert_eq!(config.provider, "openai");
        assert_eq!(config.model, "openai/gpt-5.5");
        assert!(path.exists());
    }

    #[test]
    fn load_from_valid_toml_parses_correctly() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        write!(
            tmpfile,
            r#"
provider = "anthropic"
api_key = "test-key-123"
endpoint = "https://custom.example.com/v1"
model = "claude-sonnet-4"
theme = "catppuccin"
log_level = "debug"
reasoning_effort = "high"
"#
        )
        .unwrap();

        let config = Config::load_from(tmpfile.path()).unwrap();
        assert_eq!(config.provider, "anthropic");
        assert_eq!(config.api_key, "test-key-123");
        assert_eq!(
            config.endpoint,
            Some("https://custom.example.com/v1".to_string())
        );
        assert_eq!(config.model, "claude-sonnet-4");
        assert_eq!(config.theme, "catppuccin");
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.reasoning_effort, Some(Effort::High));
    }

    #[test]
    fn load_from_invalid_toml_returns_error() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        write!(tmpfile, "not valid toml [[[[").unwrap();

        let result = Config::load_from(tmpfile.path());
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), ConfigError::ParseError(_, _)));
    }

    #[test]
    fn valid_config_string_parses_theme() {
        let toml_str = r#"theme = "catppuccin""#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.theme, "catppuccin");
        assert_eq!(config.log_level, "info"); // default when not specified
    }

    #[test]
    fn valid_config_string_parses_log_level() {
        let toml_str = r#"log_level = "debug""#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.theme, ""); // default when not specified
    }

    #[test]
    fn valid_config_string_parses_both_fields() {
        let toml_str = "theme = \"catppuccin\"\nlog_level = \"trace\"";
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.theme, "catppuccin");
        assert_eq!(config.log_level, "trace");
    }

    #[test]
    fn malformed_toml_returns_error() {
        let malformed = "theme = not_a_valid_value";
        assert!(toml::from_str::<Config>(malformed).is_err());
    }

    #[test]
    fn empty_config_returns_defaults() {
        let empty = "";
        let config: Config = toml::from_str(empty).unwrap_or_default();
        assert_eq!(config.theme, "");
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn load_from_missing_file_creates_default_config() {
        let tempdir = tempfile::tempdir().unwrap();
        let path = tempdir.path().join("config.toml");

        let config = Config::load_from(&path).unwrap();

        assert!(path.exists());
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("provider = \"openai\""));
        assert!(contents.contains("model = \"openai/gpt-5.5\""));
        assert!(contents.contains("[providers.openai]"));
        assert!(contents.contains("auth = \"oauth\""));
        assert!(contents.contains("[providers.openrouter]"));
        assert_eq!(config.provider, "openai");
        assert_eq!(config.model, "openai/gpt-5.5");
    }

    #[test]
    fn load_from_valid_toml_parses_provider_sections() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        write!(
            tmpfile,
            r#"
provider = "openrouter"
model = "moonshotai/kimi-k2.6"
theme = "catppuccin"
log_level = "debug"

[providers.openai]
auth = "oauth"

[providers.openrouter]
auth = "api_key"
"#
        )
        .unwrap();

        let config = Config::load_from(tmpfile.path()).unwrap();

        assert_eq!(config.provider, "openrouter");
        assert_eq!(config.model, "moonshotai/kimi-k2.6");
        assert_eq!(config.providers.openai.auth, "oauth");
        assert_eq!(config.providers.openrouter.auth, "api_key");
    }
}
