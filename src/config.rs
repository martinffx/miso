use crate::agent::types::Effort;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const OPENAI_OAUTH_PROVIDER: &str = "openai_oauth";
pub const OPENAI_API_KEY_PROVIDER: &str = "openai_api_key";
pub const OPENROUTER_PROVIDER: &str = "openrouter";
pub(crate) const LEGACY_OPENAI_PROVIDER: &str = "openai";

const SUPPORTED_PROVIDERS: &[&str] = &[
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
    #[serde(default)]
    pub reasoning_effort: Option<Effort>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: String::new(),
            log_level: default_log_level(),
            provider: default_provider(),
            model: default_model(),
            reasoning_effort: None,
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

        Ok(())
    }
}

fn reject_removed_keys_at_path(path: &Path, contents: &str) -> Result<(), ConfigError> {
    match contents.parse::<toml::Table>() {
        Ok(parsed) => {
            for key in ["api_key", "endpoint"] {
                if parsed.contains_key(key) {
                    return Err(removed_config_key_error(key));
                }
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
        "theme = \"\"\n",
        "log_level = \"info\"\n"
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
    ParseError(std::path::PathBuf, toml::de::Error),
    Validation(String),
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
            ConfigError::Validation(message) => f.write_str(message),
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
        assert_eq!(config.provider, OPENAI_OAUTH_PROVIDER);
        assert_eq!(config.model, "openai/gpt-5.5");
        assert_eq!(config.reasoning_effort, None);
    }

    #[test]
    fn provider_profiles_resolve_expected_model_catalogs() {
        assert_eq!(
            models_for_provider(OPENAI_OAUTH_PROVIDER),
            &["openai/gpt-5.5"]
        );
        assert_eq!(
            models_for_provider(OPENAI_API_KEY_PROVIDER),
            &["openai/gpt-5.5"]
        );
        assert_eq!(
            models_for_provider(OPENROUTER_PROVIDER),
            &["moonshotai/kimi-k2.6"]
        );
        assert!(models_for_provider("unknown").is_empty());
    }

    #[test]
    fn load_from_missing_file_returns_defaults() {
        let tempdir = tempfile::tempdir().unwrap();
        let path = tempdir.path().join("miso.toml");

        let config = Config::load_from(&path).unwrap();

        assert_eq!(config.provider, OPENAI_OAUTH_PROVIDER);
        assert_eq!(config.model, "openai/gpt-5.5");
        assert!(path.exists());
    }

    #[test]
    fn load_from_valid_toml_parses_correctly() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        write!(
            tmpfile,
            r#"
provider = "openrouter"
model = "moonshotai/kimi-k2.6"
theme = "catppuccin"
log_level = "debug"
reasoning_effort = "high"
"#
        )
        .unwrap();

        let config = Config::load_from(tmpfile.path()).unwrap();
        assert_eq!(config.provider, OPENROUTER_PROVIDER);
        assert_eq!(config.model, "moonshotai/kimi-k2.6");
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
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn valid_config_string_parses_log_level() {
        let toml_str = r#"log_level = "debug""#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.theme, "");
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
        assert_eq!(config.provider, OPENAI_OAUTH_PROVIDER);
    }

    #[test]
    fn load_from_missing_file_creates_default_config() {
        let tempdir = tempfile::tempdir().unwrap();
        let path = tempdir.path().join("miso.toml");

        let config = Config::load_from(&path).unwrap();

        assert!(path.exists());
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("provider = \"openai_oauth\""));
        assert!(contents.contains("model = \"openai/gpt-5.5\""));
        assert!(!contents.contains("[providers."));
        assert_eq!(config.provider, OPENAI_OAUTH_PROVIDER);
        assert_eq!(config.model, "openai/gpt-5.5");
    }

    #[test]
    fn env_values_override_file_values_for_supported_scalar_settings() {
        let mut config = Config {
            provider: OPENAI_OAUTH_PROVIDER.to_string(),
            model: "openai/gpt-5.5".to_string(),
            theme: "default".to_string(),
            log_level: "info".to_string(),
            reasoning_effort: Some(Effort::Low),
        };

        config
            .apply_env_overrides_from(|key| match key {
                "MISO_PROVIDER" => Some(OPENROUTER_PROVIDER.to_string()),
                "MISO_MODEL" => Some("moonshotai/kimi-k2.6".to_string()),
                "MISO_THEME" => Some("catppuccin".to_string()),
                "MISO_LOG_LEVEL" => Some("debug".to_string()),
                "MISO_REASONING_EFFORT" => Some("high".to_string()),
                _ => None,
            })
            .unwrap();

        assert_eq!(config.provider, OPENROUTER_PROVIDER);
        assert_eq!(config.model, "moonshotai/kimi-k2.6");
        assert_eq!(config.theme, "catppuccin");
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.reasoning_effort, Some(Effort::High));
    }

    #[test]
    fn unsupported_provider_values_return_startup_errors() {
        let config = Config {
            provider: "anthropic".to_string(),
            ..Config::default()
        };

        let err = config.validate().unwrap_err();

        assert_eq!(
            err.to_string(),
            "unsupported provider 'anthropic'; supported providers: openai_oauth, openai_api_key, openrouter"
        );
    }

    #[test]
    fn config_path_prefers_xdg_config_home() {
        let path = config_path_from(
            Some(PathBuf::from("/tmp/xdg-config")),
            Some(PathBuf::from("/Users/tester")),
        );

        assert_eq!(path, PathBuf::from("/tmp/xdg-config/miso/miso.toml"));
    }

    #[test]
    fn config_path_falls_back_to_home_dot_config() {
        let path = config_path_from(None, Some(PathBuf::from("/Users/tester")));

        assert_eq!(path, PathBuf::from("/Users/tester/.config/miso/miso.toml"));
    }

    #[test]
    fn legacy_openai_provider_is_replaced_with_default_config() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        write!(
            tmpfile,
            "provider = \"openai\"\nmodel = \"openai/gpt-4\"\nlog_level = \"debug\"\n"
        )
        .unwrap();

        let config = Config::load_from(tmpfile.path()).unwrap();
        let contents = std::fs::read_to_string(tmpfile.path()).unwrap();

        assert_eq!(config, Config::default());
        assert!(contents.contains("provider = \"openai_oauth\""));
        assert!(contents.contains("model = \"openai/gpt-5.5\""));
        assert!(contents.contains("log_level = \"info\""));
    }

    #[test]
    fn removed_api_key_config_returns_migration_guidance() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        writeln!(tmpfile, "api_key = \"sk-test\"").unwrap();

        let err = Config::load_from(tmpfile.path()).unwrap_err();

        assert_eq!(
            err.to_string(),
            "config key 'api_key' has been removed; store provider credentials with `miso auth openai`, `miso auth openrouter`, or environment variables instead"
        );
    }

    #[test]
    fn removed_endpoint_config_returns_migration_guidance() {
        let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
        writeln!(tmpfile, "endpoint = \"https://example.com/v1\"").unwrap();

        let err = Config::load_from(tmpfile.path()).unwrap_err();

        assert_eq!(
            err.to_string(),
            "config key 'endpoint' has been removed; custom OpenAI endpoints are no longer supported"
        );
    }

    #[test]
    fn empty_model_values_return_startup_errors() {
        let config = Config {
            model: "   ".to_string(),
            ..Config::default()
        };

        let err = config.validate().unwrap_err();

        assert_eq!(err.to_string(), "model must not be empty");
    }
}
