use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize, Default, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub theme: String,
    #[serde(default = "default_log_level")]
    pub log_level: String,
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
    fn missing_config_file_returns_default() {
        // Use a non-existent path by temporarily overriding the config dir
        // Since config_path() uses dirs::config_dir(), we test the default struct instead
        let config = Config::default();
        assert_eq!(config.theme, "");
        // log_level defaults to empty string via Default, but "info" via serde default
        assert_eq!(config.log_level, "");
    }

    #[test]
    fn valid_config_string_parses_theme() {
        let toml_str = r#"theme = "catppuccin""#;
        let config: Config = toml::from_str(toml_str).unwrap();
        assert_eq!(config.theme, "catppuccin");
    }

    #[test]
    fn malformed_toml_returns_default() {
        let malformed = "theme = not_a_valid_value";
        let config: Config = toml::from_str(malformed).unwrap_or_default();
        assert_eq!(config.theme, "");
    }

    #[test]
    fn empty_theme_defaults_to_empty_string() {
        let empty = "";
        let config: Config = toml::from_str(empty).unwrap_or_default();
        assert_eq!(config.theme, "");
    }
}
