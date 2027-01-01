//! The `update` setting: how Miso takes up a newer release.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SelfUpdateSetting {
    Auto,
    #[default]
    Ask,
    Off,
}

impl SelfUpdateSetting {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Ask, Self::Off];

    /// The value as `miso.toml` writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }
}

/// TOML also accepts tables for enum variants. This setting takes only a string.
pub(super) fn read<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<SelfUpdateSetting, D::Error> {
    let name = String::deserialize(input)
        .map_err(|_| serde::de::Error::custom("update must be auto, ask or off"))?;
    SelfUpdateSetting::deserialize(serde::de::value::StringDeserializer::new(name))
}

#[cfg(test)]
mod tests {
    use super::super::{Config, ModelNames, Setting, edit};
    use super::*;

    fn load(contents: &str) -> Result<SelfUpdateSetting, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("miso.toml");
        std::fs::write(&path, contents).unwrap();
        Config::load_with_state_from(&path, &ModelNames::default())
            .map(|loaded| loaded.saved.update)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn each_value_parses_and_a_missing_key_means_ask() {
        for setting in SelfUpdateSetting::ALL {
            let contents = format!("update = \"{}\"\n", setting.as_str());
            assert_eq!(load(&contents), Ok(setting));
        }
        assert_eq!(load(""), Ok(SelfUpdateSetting::Ask));
    }

    #[test]
    fn an_unknown_value_is_refused_with_its_name() {
        let error = load("update = \"weekly\"\n").unwrap_err();
        assert!(error.contains("`weekly`"), "{error}");
        for raw in ["true", "{ auto = {} }"] {
            let error = load(&format!("update = {raw}\n")).unwrap_err();
            assert!(error.contains("update must be auto, ask or off"), "{error}");
        }
    }

    #[test]
    fn saving_it_keeps_the_comment() {
        let doc = "update = \"auto\" # mine\n";
        let out = edit::set(doc, &Setting::SelfUpdate(SelfUpdateSetting::Off)).unwrap();
        assert_eq!(out, "update = \"off\" # mine\n");
    }
}
