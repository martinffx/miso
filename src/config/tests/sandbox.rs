use super::*;
use crate::config::SandboxMode;

fn sandbox_of(contents: &str) -> LoadedSandbox {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    LoadedSandbox {
        effective: loaded.config.sandbox,
        saved: loaded.saved.sandbox_mode,
    }
}

struct LoadedSandbox {
    effective: SandboxMode,
    saved: SandboxMode,
}

#[test]
fn without_a_sandbox_section_the_mode_is_on() {
    let loaded = sandbox_of("");
    assert_eq!(loaded.effective, SandboxMode::On);
    assert_eq!(loaded.saved, SandboxMode::On);
    assert_eq!(Config::default().sandbox, SandboxMode::On);
}

#[test]
fn each_mode_parses() {
    for (text, expected) in [("on", SandboxMode::On), ("off", SandboxMode::Off)] {
        let loaded = sandbox_of(&format!("[sandbox]\nmode = \"{text}\"\n"));
        assert_eq!(loaded.effective, expected, "{text}");
        assert_eq!(loaded.saved, expected, "{text}");
    }
}

#[test]
fn the_old_prompt_mode_is_on_without_a_warning() {
    let (loaded, output) = warnings_of("[sandbox]\nmode = \"prompt\"\n");
    assert_eq!(loaded.effective, SandboxMode::On);
    assert_eq!(loaded.saved, SandboxMode::On);
    assert!(!output.contains("WARN"), "{output}");
    // As a peer that still serializes it sends it.
    let decoded: SandboxMode = serde_json::from_value(serde_json::json!("Prompt")).unwrap();
    assert_eq!(decoded, SandboxMode::On);
}

/// Loads `contents`, and returns what was logged at WARN and above while doing it.
fn warnings_of(contents: &str) -> (LoadedSandbox, String) {
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for LogWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let loaded = sandbox_of(contents);
    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    (loaded, output)
}

#[test]
fn an_unknown_mode_warns_and_gives_on() {
    let (loaded, output) = warnings_of("[sandbox]\nmode = \"strict\"\n");
    assert_eq!(loaded.effective, SandboxMode::On);
    assert_eq!(loaded.saved, SandboxMode::On);

    let warn_lines: Vec<_> = output
        .lines()
        .filter(|line| line.contains("WARN"))
        .collect();
    assert_eq!(warn_lines.len(), 1, "{output}");
    assert!(warn_lines[0].contains("sandbox"), "{output}");
    assert!(warn_lines[0].contains("strict"), "{output}");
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
        assert_eq!(sandbox_of(&text).effective, mode);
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
