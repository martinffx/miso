use super::*;

#[test]
fn load_from_missing_file_returns_defaults() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");

    let config = Config::load_from(&path).unwrap();

    assert_eq!(
        config.model,
        ModelId::from_legacy(
            ProviderKind::OpenRouter,
            "deepseek/deepseek-v4.1-flash-1017"
        )
    );
    assert_eq!(config.mode, "code");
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
file_reference_git_timeout_ms = 1500
"#
    )
    .unwrap();

    let config = Config::load_from(tmpfile.path()).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenRouter, "moonshotai/kimi-k2.6")
    );
    assert_eq!(config.theme, "catppuccin");
    assert_eq!(config.log_level, "debug");
    assert_eq!(config.reasoning_effort, Some(Effort::High));
    assert_eq!(config.file_reference_git_timeout_ms, 1_500);
}

#[test]
fn load_from_parses_tool_limit_overrides() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    write!(
        tmpfile,
        r#"
        [tools.limits]
        arguments_bytes = 1024
        calls_per_turn = 8
        concurrent_tools = 2
        edit_source_bytes = 2048
        edit_result_bytes = 4096
        "#
    )
    .unwrap();

    let config = Config::load_from(tmpfile.path()).unwrap();

    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024);
    assert_eq!(config.tools.limits.calls_per_turn.get(), 8);
    assert_eq!(config.tools.limits.concurrent_tools.get(), 2);
    assert_eq!(config.tools.limits.edit_source_bytes.get(), 2048);
    assert_eq!(config.tools.limits.edit_result_bytes.get(), 4096);
}

#[test]
fn partial_tool_limit_overrides_preserve_defaults() {
    let config: Config = toml::from_str(
        r#"
        [tools.limits]
        concurrent_tools = 2
        "#,
    )
    .unwrap();

    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024 * 1024);
    assert_eq!(config.tools.limits.concurrent_tools.get(), 2);
    assert_eq!(
        config.tools.limits.edit_result_bytes.get(),
        10 * 1024 * 1024
    );
}

#[test]
fn tool_limits_must_be_positive() {
    // `NonZeroUsize` can no longer represent zero, so this is exercised via
    // TOML parsing (a `NonZeroUsize` rejection) rather than a struct literal followed by a runtime `validate()` call.
    for name in [
        "arguments_bytes",
        "calls_per_turn",
        "concurrent_tools",
        "edit_source_bytes",
        "edit_result_bytes",
    ] {
        let err = toml::from_str::<Config>(&format!("[tools.limits]\n{name} = 0")).unwrap_err();

        assert!(
            err.to_string().contains(&format!("{name} = 0")) && err.to_string().contains("nonzero"),
            "{name}: {err}"
        );
    }
}

#[test]
fn mode_plan_parses_as_startup_mode() {
    let toml_str = r#"mode = "plan""#;

    let config: Config = toml::from_str(toml_str).unwrap();

    assert_eq!(config.mode, "plan");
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
    assert_eq!(config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(config.mode, "code");
}

#[test]
fn load_from_missing_file_creates_default_config() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");

    let config = Config::load_from(&path).unwrap();

    assert!(path.exists());
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(!contents.contains("provider ="));
    assert!(contents.contains("model = \"openrouter/deepseek/deepseek-v4.1-flash-1017\""));
    assert!(contents.contains("mode = \"code\""));
    assert!(contents.contains("file_reference_git_timeout_ms = 2000"));
    assert!(contents.contains("[tools.limits]"));
    assert!(contents.contains("arguments_bytes = 1048576"));
    assert!(!contents.contains("[providers."));
    assert_eq!(
        config.model,
        ModelId::from_legacy(
            ProviderKind::OpenRouter,
            "deepseek/deepseek-v4.1-flash-1017"
        )
    );
    assert_eq!(config.mode, "code");
    assert_eq!(config.decision_model, None);
    assert!(!config.auto_approval);
    assert!(!contents.contains("decision_model"));
    assert!(!contents.contains("auto_approval"));
}

#[test]
fn decision_model_parses_provider_and_arbitrary_model_segments() {
    let config: Config = toml::from_str(r#"decision_model = "openai/gpt-6-luna""#).unwrap();
    assert_eq!(
        config.decision_model,
        Some("openai/gpt-6-luna".parse().unwrap())
    );

    let config: Config =
        toml::from_str(r#"decision_model = "openrouter/anthropic/claude-opus-5.5""#).unwrap();
    assert_eq!(
        config.decision_model,
        Some("openrouter/anthropic/claude-opus-5.5".parse().unwrap())
    );
}

#[test]
fn decision_model_rejects_empty_invalid_and_unqualified_values() {
    for raw in [
        "",
        "   ",
        "gpt-6-luna",
        "openai/",
        "openai/   ",
        "bogus/model",
    ] {
        let toml_str = format!(r#"decision_model = "{raw}""#);
        assert!(toml::from_str::<Config>(&toml_str).is_err(), "{raw}");
    }
    // `provider` is never paired with `decision_model`.
    assert!(
        toml::from_str::<Config>("provider = \"openrouter\"\ndecision_model = \"gpt-6-luna\"")
            .is_err()
    );
}

#[test]
fn auto_approval_with_decision_model_stays_enabled() {
    let config: Config = toml::from_str(
        r#"
decision_model = "openai/gpt-6-luna"
auto_approval = true
"#,
    )
    .unwrap();
    assert!(config.auto_approval);
    assert_eq!(
        config.decision_model,
        Some("openai/gpt-6-luna".parse().unwrap())
    );
}

#[test]
fn auto_approval_without_decision_model_disables_with_warning_and_keeps_saved_default() {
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

    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");
    std::fs::write(&path, "auto_approval = true\n").unwrap();

    let loaded = Config::load_with_state_from(&path).unwrap();
    assert!(!loaded.config.auto_approval);
    assert_eq!(loaded.config.decision_model, None);
    assert!(loaded.saved.auto_approval);

    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let warn_lines: Vec<_> = output
        .lines()
        .filter(|line| line.contains("WARN"))
        .collect();
    assert_eq!(warn_lines.len(), 1, "{output}");
    assert!(warn_lines[0].contains("auto_approval"), "{output}");
    assert!(warn_lines[0].contains("decision_model"), "{output}");
}

fn spinner_verbs_of(toml_str: &str) -> SpinnerVerbs {
    toml::from_str::<Config>(toml_str).unwrap().spinner_verbs
}

#[test]
fn spinner_verbs_true_or_missing_is_default() {
    assert_eq!(
        spinner_verbs_of("spinner_verbs = true"),
        SpinnerVerbs::Default
    );
    assert_eq!(spinner_verbs_of(""), SpinnerVerbs::Default);
    assert_eq!(Config::default().spinner_verbs, SpinnerVerbs::Default);
}

#[test]
fn spinner_verbs_false_or_empty_list_is_off() {
    assert_eq!(spinner_verbs_of("spinner_verbs = false"), SpinnerVerbs::Off);
    assert_eq!(spinner_verbs_of("spinner_verbs = []"), SpinnerVerbs::Off);
}

#[test]
fn spinner_verbs_list_is_custom() {
    let SpinnerVerbs::Custom(custom) =
        spinner_verbs_of(r#"spinner_verbs = ["Cooking", "Hyperspacing"]"#)
    else {
        panic!("expected Custom");
    };

    assert_eq!(custom.words(), ["Cooking", "Hyperspacing"]);
}

#[test]
fn spinner_verbs_blank_and_ellipsis_words_are_cleaned_at_load() {
    let SpinnerVerbs::Custom(custom) =
        spinner_verbs_of(r#"spinner_verbs = ["Cooking…", " ", "Noodling..."]"#)
    else {
        panic!("expected Custom");
    };
    assert_eq!(custom.words(), ["Cooking", "Noodling"]);

    assert_eq!(
        spinner_verbs_of(r#"spinner_verbs = ["", "  "]"#),
        SpinnerVerbs::Off
    );
}

#[test]
fn spinner_verbs_number_fails_naming_the_key() {
    let err = toml::from_str::<Config>("spinner_verbs = 3").unwrap_err();

    assert!(err.to_string().contains("spinner_verbs"), "{err}");
}

fn load_keybinds(toml: &str, env: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");
    std::fs::write(&path, toml).unwrap();
    Config::load_from_env(&path, |key| {
        env.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_string())
    })
}

#[test]
fn no_keybinds_table_is_the_default_keymap() {
    let config = load_keybinds("", &[]).unwrap();

    assert_eq!(config.keymap, crate::keymap::Keymap::default());
}

#[test]
fn keybinds_table_is_loaded_into_the_keymap() {
    let config = load_keybinds("[keybinds]\nleader = \"ctrl+g\"\n", &[]).unwrap();

    assert_eq!(
        config.keymap.resolve(&[], "ctrl+g".parse().unwrap()),
        crate::keymap::Resolution::Prefix
    );
}

#[test]
fn keybinds_survive_env_overrides() {
    let config = load_keybinds(
        "[keybinds]\nleader = \"ctrl+g\"\n",
        &[("MISO_MODEL", "openrouter/auto")],
    )
    .unwrap();

    assert_eq!(
        config.keymap.resolve(&[], "ctrl+g".parse().unwrap()),
        crate::keymap::Resolution::Prefix
    );
}

#[test]
fn an_invalid_keybind_names_the_entry() {
    let err = load_keybinds("[keybinds]\n\"command.nope\" = \"ctrl+o\"\n", &[]).unwrap_err();

    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("command.nope")),
        "{err}"
    );
}

#[test]
fn keybinds_must_be_a_table() {
    let err = load_keybinds("keybinds = \"ctrl+o\"\n", &[]).unwrap_err();

    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("keybinds")),
        "{err}"
    );
}
