//! Load warnings for keys of `miso.toml` that nothing reads, such as a misspelt one. `[keybinds]`,
//! `[mcp]` and the provider tables report their own.

use super::sandbox::RawSandbox;
use super::{AgentsConfig, PermissionsConfig, RawConfig, ToolLimits, ToolsConfig};
use serde::de::value::Error;
use serde::de::{Deserialize, Deserializer, Error as _, Visitor};

/// The key names struct `T` reads from its table, as serde knows them.
fn keys_of<'de, T: Deserialize<'de>>() -> &'static [&'static str] {
    let mut keys: &[&str] = &[];
    // Always an error: it only asks `T` which fields it wants.
    let _ = T::deserialize(FieldNames(&mut keys));
    keys
}

struct FieldNames<'a>(&'a mut &'static [&'static str]);

impl<'de> Deserializer<'de> for FieldNames<'_> {
    type Error = Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, Error> {
        *self.0 = fields;
        Err(Error::custom("only the field names are read"))
    }

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Error> {
        Err(Error::custom("not a struct"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf option unit
        unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
    }
}

/// One warning for each unknown key of the config file's `table`, named by its full path.
pub(super) fn warnings(table: &toml::Table) -> Vec<String> {
    // `RawConfig` leaves these two tables to their own parsers.
    let top_level = [keys_of::<RawConfig>(), &["keybinds", "mcp"]].concat();
    let sections: [(&[&str], &[&str]); 6] = [
        (&[], &top_level),
        (&["tools"], keys_of::<ToolsConfig>()),
        (&["tools", "limits"], keys_of::<ToolLimits>()),
        (&["agents"], keys_of::<AgentsConfig>()),
        (&["permissions"], keys_of::<PermissionsConfig>()),
        (&["sandbox"], keys_of::<RawSandbox>()),
    ];
    let mut warnings = Vec::new();
    for (path, known) in sections {
        let section = path.iter().try_fold(table, |table, name| {
            table.get(*name).and_then(toml::Value::as_table)
        });
        for key in section.into_iter().flat_map(toml::Table::keys) {
            if !known.contains(&key.as_str()) {
                let name = [path, &[key.as_str()]].concat().join(".");
                warnings.push(format!("unknown config key '{name}' is ignored"));
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::super::{Config, ModelNames, default_config_toml};

    fn load_warnings(contents: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("miso.toml");
        std::fs::write(&path, contents).unwrap();
        Config::load_with_state_from(&path, &ModelNames::default())
            .unwrap()
            .warnings
    }

    #[test]
    fn an_unknown_key_is_named_with_its_section() {
        let cases = [
            ("them = \"dracula\"", "them"),
            ("[agent]\nmax_concurrent = 4", "agent"),
            ("[agents]\nmax_concurent = 4", "agents.max_concurent"),
            ("[tools]\nlimit = 4", "tools.limit"),
            ("[tools.limits]\nread_line = 4", "tools.limits.read_line"),
            ("[permissions]\nshel = []", "permissions.shel"),
            ("[sandbox]\nmodes = \"off\"", "sandbox.modes"),
        ];
        for (contents, key) in cases {
            assert_eq!(
                load_warnings(contents),
                [format!("unknown config key '{key}' is ignored")],
                "{contents}"
            );
        }
    }

    #[test]
    fn a_legacy_fullscreen_key_loads_with_an_unknown_key_warning() {
        for contents in ["fullscreen = true\n", "fullscreen = false\n"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("miso.toml");
            std::fs::write(&path, contents).unwrap();

            let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

            assert_eq!(
                loaded.warnings,
                ["unknown config key 'fullscreen' is ignored"],
                "{contents}"
            );
        }
    }

    #[test]
    fn known_keys_give_no_warning() {
        let every_other_key = r#"
            provider = "openrouter"
            model = "a/b"
            reasoning_effort = "low"
            decision_model = "openrouter/a/b"
            auto_approval = false
            flush_on_exit = false
            spinner_verbs = false
            claude_code_prompt = true
            [permissions]
            shell = []
            mcp = []
            read_roots = []
            [sandbox]
            mode = "off"
            [openrouter]
            url = "https://example.com/v1"
            [openai]
            url = "https://example.com/v1"
            [keybinds]
            [mcp]
            [providers]
        "#;
        for contents in [default_config_toml(), every_other_key] {
            assert!(load_warnings(contents).is_empty(), "{contents}");
        }
    }
}
