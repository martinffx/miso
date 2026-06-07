use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub theme: String,
    #[serde(default = "default_log_level")]
    pub log_level: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: String::new(),
            log_level: default_log_level(),
        }
    }
}

fn default_log_level() -> String {
    "info".to_string()
}

impl Config {
    /// Load config from the platform-specific config directory.
    /// Falls back to default config if file is missing or malformed.
    pub fn load() -> Self {
        let config_path = config_path();
        if !config_path.exists() {
            return Config::default();
        }
        let contents = match std::fs::read_to_string(&config_path) {
            Ok(c) => c,
            Err(_) => return Config::default(),
        };
        toml::from_str(&contents).unwrap_or_default()
    }
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("miso")
        .join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_returns_info_log_level() {
        let config = Config::default();
        assert_eq!(config.theme, "");
        assert_eq!(config.log_level, "info");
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
    fn malformed_toml_returns_default() {
        let malformed = "theme = not_a_valid_value";
        let config: Config = toml::from_str(malformed).unwrap_or_default();
        assert_eq!(config.theme, "");
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn empty_config_returns_defaults() {
        let empty = "";
        let config: Config = toml::from_str(empty).unwrap_or_default();
        assert_eq!(config.theme, "");
        assert_eq!(config.log_level, "info");
    }
}
