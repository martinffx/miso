use super::*;
use crate::config::SandboxMode;

fn saved_mode_of(contents: &str) -> SandboxMode {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    loaded.saved.sandbox_mode
}

#[test]
fn without_a_sandbox_section_the_mode_is_on() {
    assert_eq!(saved_mode_of(""), SandboxMode::On);
}

#[test]
fn each_mode_parses() {
    for (text, expected) in [("on", SandboxMode::On), ("off", SandboxMode::Off)] {
        let saved = saved_mode_of(&format!("[sandbox]\nmode = \"{text}\"\n"));
        assert_eq!(saved, expected, "{text}");
    }
}

#[test]
fn a_wrongly_typed_sandbox_section_is_an_error() {
    assert!(toml::from_str::<Config>(r#"sandbox = "prompt""#).is_err());
    assert!(toml::from_str::<Config>("[sandbox]\nmode = 5").is_err());
}

#[test]
fn the_old_prompt_mode_is_on_without_a_warning() {
    let contents = "[sandbox]\nmode = \"prompt\"\n";
    assert_eq!(saved_mode_of(contents), SandboxMode::On);
    assert!(load_warnings(contents).is_empty());
    // As a peer that still serializes it sends it.
    let decoded: SandboxMode = serde_json::from_value(serde_json::json!("Prompt")).unwrap();
    assert_eq!(decoded, SandboxMode::On);
}

fn load_warnings(contents: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    loaded.warnings
}

#[test]
fn an_unknown_mode_is_a_load_warning_and_gives_on() {
    let contents = "[sandbox]\nmode = \"strict\"\n";

    assert_eq!(
        load_warnings(contents),
        ["unknown sandbox mode 'strict'; using 'on'"]
    );
    assert_eq!(saved_mode_of(contents), SandboxMode::On);
}

#[test]
fn a_known_or_missing_mode_loads_without_a_warning() {
    for contents in ["", "[sandbox]\n", "[sandbox]\nmode = \"off\"\n"] {
        assert!(load_warnings(contents).is_empty(), "{contents}");
    }
}

#[test]
fn saving_the_mode_writes_the_sandbox_section_and_reloads() {
    for mode in [SandboxMode::Off, SandboxMode::On] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("miso.toml");
        let saved = edit::save(
            &path,
            &Setting::SandboxMode(mode),
            &ProviderTable::built_in(),
            &ModelNames::default(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(saved.sandbox_mode, mode);

        let text = std::fs::read_to_string(&path).unwrap();
        let table: toml::Table = text.parse().unwrap();
        assert_eq!(table["sandbox"]["mode"].as_str(), Some(mode.as_str()));
        assert_eq!(saved_mode_of(&text), mode);
    }
}

#[test]
fn saving_the_mode_keeps_the_rest_of_the_file() {
    let out = edit::set(
        "# keep\nmode = \"code\"\n\n[sandbox]\nmode = \"on\" # note\n",
        &Setting::SandboxMode(SandboxMode::Off),
    )
    .unwrap();
    assert_eq!(
        out,
        "# keep\nmode = \"code\"\n\n[sandbox]\nmode = \"off\" # note\n"
    );
}

#[test]
fn the_mode_applies_on_restart_and_is_named_by_its_toml_key() {
    assert!(SettingKey::SandboxMode.applies_on_restart());
    assert_eq!(SettingKey::SandboxMode.to_string(), "sandbox.mode");
    assert_eq!(
        Setting::SandboxMode(SandboxMode::Off).key(),
        SettingKey::SandboxMode
    );
}
