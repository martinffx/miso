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
    for (text, expected) in [
        ("on", SandboxMode::On),
        ("prompt", SandboxMode::Prompt),
        ("off", SandboxMode::Off),
    ] {
        let saved = saved_mode_of(&format!("[sandbox]\nmode = \"{text}\"\n"));
        assert_eq!(saved, expected, "{text}");
    }
}

#[test]
fn a_wrongly_typed_sandbox_section_is_an_error() {
    assert!(toml::from_str::<Config>(r#"sandbox = "prompt""#).is_err());
    assert!(toml::from_str::<Config>("[sandbox]\nmode = 5").is_err());
}

#[derive(Clone, Default)]
struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// This thread's warnings, for as long as the returned value lives.
struct Warnings {
    logs: LogWriter,
    _guard: tracing::subscriber::DefaultGuard,
}

impl Warnings {
    fn text(&self) -> String {
        String::from_utf8(self.logs.0.lock().unwrap().clone()).unwrap()
    }
}

fn captured_warnings() -> Warnings {
    let logs = LogWriter::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    Warnings {
        logs,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

#[test]
fn an_unknown_mode_warns_and_gives_on() {
    let logs = captured_warnings();

    assert_eq!(
        saved_mode_of("[sandbox]\nmode = \"strict\"\n"),
        SandboxMode::On
    );

    let output = logs.text();
    let warn_lines: Vec<_> = output
        .lines()
        .filter(|line| line.contains("WARN"))
        .collect();
    assert_eq!(warn_lines.len(), 1, "{output}");
    assert!(warn_lines[0].contains("sandbox"), "{output}");
    assert!(warn_lines[0].contains("strict"), "{output}");
}

#[test]
fn rereading_an_unknown_mode_does_not_warn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "[sandbox]\nmode = \"strict\"\n").unwrap();
    let (providers, names) = (ProviderTable::built_in(), ModelNames::default());
    let logs = captured_warnings();

    SavedDefaults::read(&path, &providers, &names, &Default::default()).unwrap();

    assert_eq!(logs.text(), "");
}

#[test]
fn saving_the_mode_writes_the_sandbox_section_and_reloads() {
    for mode in [SandboxMode::Off, SandboxMode::Prompt, SandboxMode::On] {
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
        Setting::SandboxMode(SandboxMode::Prompt).key(),
        SettingKey::SandboxMode
    );
}
