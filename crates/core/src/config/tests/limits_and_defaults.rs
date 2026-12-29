use super::*;

#[test]
fn operational_limit_overrides_are_loaded() {
    for (name, value) in OPERATIONAL_DEFAULTS {
        let config: Config =
            toml::from_str(&format!("[tools.limits]\n{name} = {}", value + 1)).unwrap();
        assert_ne!(config.tools.limits, ToolLimits::default(), "{name}");
        config.validate().unwrap();
    }
}

#[test]
fn operational_limits_reject_zero_with_setting_name() {
    // A zero tool limit is a parse-time `NonZeroUsize` rejection, not a
    // runtime `validate()` check, so the TOML itself fails to deserialize
    // into `Config`. serde's message does not name the key; toml's span
    // snippet does.
    for (name, _) in OPERATIONAL_DEFAULTS {
        let err = toml::from_str::<Config>(&format!("[tools.limits]\n{name} = 0")).unwrap_err();
        assert!(
            err.to_string().contains(&format!("{name} = 0")) && err.to_string().contains("nonzero"),
            "{name}: {err}"
        );
    }
}

#[test]
fn operational_defaults_are_emitted_and_round_trip() {
    let contents = default_config_toml();
    for (name, value) in OPERATIONAL_DEFAULTS {
        assert!(contents.contains(&format!("{name} = {value}\n")), "{name}");
    }
    let config: Config = toml::from_str(contents).unwrap();
    assert_eq!(config.tools.limits, ToolLimits::default());
}

#[test]
fn operational_shell_default_cannot_exceed_maximum() {
    let config: Config =
        toml::from_str("[tools.limits]\nshell_default_timeout_ms = 11\nshell_max_timeout_ms = 10")
            .unwrap();
    let message = config.validate().unwrap_err().to_string();
    assert!(message.contains("tools.limits.shell_default_timeout_ms"));
    assert!(message.contains("tools.limits.shell_max_timeout_ms"));
    let equal: Config =
        toml::from_str("[tools.limits]\nshell_default_timeout_ms = 10\nshell_max_timeout_ms = 10")
            .unwrap();
    equal.validate().unwrap();
}

#[test]
fn default_config_has_all_sensible_defaults() {
    let config = Config::default();
    assert_eq!(config.theme, "");
    assert_eq!(config.log_level, "info");
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "deepseek/deepseek-v4.1-flash-1214")
    );
    assert_eq!(config.mode, "code");
    assert_eq!(config.reasoning_effort, None);
    assert_eq!(config.file_reference_git_timeout_ms, 2_000);
    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024 * 1024);
    assert_eq!(config.tools.limits.calls_per_turn.get(), 4096);
    assert_eq!(config.tools.limits.concurrent_tools.get(), 128);
    assert_eq!(
        config.tools.limits.edit_source_bytes.get(),
        10 * 1024 * 1024
    );
    assert_eq!(
        config.tools.limits.edit_result_bytes.get(),
        10 * 1024 * 1024
    );
}

#[test]
fn missing_verbosity_starts_at_normal_in_config_and_on_the_wire() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "").unwrap();
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert_eq!(Config::default().verbosity, Verbosity::Normal);
    assert_eq!(loaded.config.verbosity, Verbosity::Normal);
    assert_eq!(loaded.saved.verbosity, Verbosity::Normal);

    let mut wire = serde_json::to_value(loaded.saved).unwrap();
    assert_eq!(
        wire.as_object_mut().unwrap().remove("verbosity"),
        Some("normal".into())
    );
    let read: SavedDefaults = serde_json::from_value(wire).unwrap();
    assert_eq!(read.verbosity, Verbosity::Normal);
}

#[test]
fn saving_another_setting_defaults_a_table_shaped_verbosity_to_normal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "verbosity = { quiet = {} }\n").unwrap();

    let saved = edit::save(
        &path,
        &Setting::FlushOnExit(true),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(saved.flush_on_exit);
    assert_eq!(saved.verbosity, Verbosity::Normal);
}

#[test]
fn editing_verbosity_keeps_the_comment() {
    let doc = "verbosity = \"quiet\" # saved\n";
    let out = edit::set(doc, &Setting::Verbosity(Verbosity::Verbose)).unwrap();
    assert_eq!(out, "verbosity = \"verbose\" # saved\n");
}

#[test]
fn fullscreen_is_on_when_nothing_says_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert!(loaded.config.fullscreen);
    assert!(loaded.saved.fullscreen);
    assert!(Config::default().fullscreen);
}

#[test]
fn fullscreen_false_opts_into_scrollback_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "fullscreen = false\n").unwrap();
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert!(!loaded.config.fullscreen);
    assert!(!loaded.saved.fullscreen);
}

#[test]
fn an_older_daemons_state_without_fullscreen_reads_as_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    let mut wire = serde_json::to_value(&loaded.saved).unwrap();
    wire.as_object_mut().unwrap().remove("fullscreen");

    let read: crate::config::SavedDefaults = serde_json::from_value(wire).unwrap();

    assert!(read.fullscreen);
}

#[test]
fn agent_limits_default_and_validate() {
    let config = Config::default();
    assert_eq!(config.agents.max_concurrent, 128);
    let config: Config = toml::from_str("[agents]\nmax_concurrent = 7").unwrap();
    assert_eq!(config.agents.max_concurrent, 7);
    assert!(config.validate().is_ok());
    let config: Config = toml::from_str("[agents]\nmax_concurrent = 0").unwrap();
    assert_eq!(
        config.validate().unwrap_err().to_string(),
        "agents.max_concurrent must be greater than zero"
    );
}

#[test]
fn provider_profiles_resolve_expected_model_catalogs() {
    let names = ModelNames::new(std::collections::BTreeMap::from([
        (
            "openai".to_string(),
            vec!["gpt-6.2-sol".into(), "gpt-6.2-astra".into()],
        ),
        (
            "openrouter".to_string(),
            vec![
                "moonshotai/kimi-k3.1-pro".into(),
                "moonshotai/kimi-k3".into(),
                "anthropic/claude-fable-5.2".into(),
            ],
        ),
    ]));
    let table = ProviderTable::built_in();
    let openai = table.get(&profile("openai")).unwrap().model_names(&names);
    assert_eq!(openai, ["gpt-6.2-astra", "gpt-6.2-sol"]);

    let openrouter = table
        .get(&profile("openrouter"))
        .unwrap()
        .model_names(&names);
    assert_eq!(
        openrouter,
        [
            "anthropic/claude-fable-5.2",
            "moonshotai/kimi-k3",
            "moonshotai/kimi-k3.1-pro",
        ]
    );
    assert!(table.get(&profile("unknown")).is_none());
    assert!(table.get(&profile("cf")).is_none());
}

#[test]
fn configured_model_ids_parse_with_the_model_as_typed() {
    for (raw, model) in [
        ("acme/moonshotai/kimi-k3", "moonshotai/kimi-k3"),
        ("acme/@cf/qwen/qwen3.8-27b", "@cf/qwen/qwen3.8-27b"),
    ] {
        let id: ModelId = raw.parse().unwrap();
        assert_eq!(id.provider().as_str(), "acme");
        assert_eq!(id.model(), model);
        assert_eq!(id.to_string(), raw);
    }
}

fn parse_with_env_provider(
    contents: &str,
    env_provider: Option<&str>,
) -> Result<Config, ConfigError> {
    let mut table = contents.parse::<toml::Table>().unwrap();
    Config::parse_table(
        Path::new("miso.toml"),
        contents,
        &mut table,
        |key| {
            (key == "MISO_PROVIDER")
                .then(|| env_provider.map(str::to_string))
                .flatten()
        },
        &ModelNames::default(),
    )
}

#[test]
fn env_provider_replaces_an_unsupported_provider_in_the_file() {
    let contents = "provider = \"anthropic\"\nmodel = \"m\"";

    let config = parse_with_env_provider(contents, Some(OPENROUTER_PROVIDER)).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "m")
    );

    // Without the override the file's bad provider is still rejected.
    assert!(matches!(
        parse_with_env_provider(contents, None),
        Err(ConfigError::ParseError(..))
    ));
}

#[test]
fn env_provider_pairs_with_the_files_model_as_before() {
    let config =
        parse_with_env_provider("model = \"openai/gpt-5.5\"", Some(OPENROUTER_PROVIDER)).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(profile("openrouter"), "openai/gpt-5.5")
    );
    assert_eq!(config.model.model(), "openai/gpt-5.5");
}

#[test]
fn invalid_env_provider_is_a_validation_error() {
    let err = parse_with_env_provider("", Some("bogus")).unwrap_err();
    assert!(matches!(err, ConfigError::Validation(_)), "{err}");
    assert!(err.to_string().contains("unsupported provider 'bogus'"));
}

#[test]
fn a_newly_generated_config_file_has_an_agent_limit_of_128() {
    assert!(default_config_toml().contains("max_concurrent = 128\n"));
    let config: Config = toml::from_str(default_config_toml()).unwrap();
    assert_eq!(config.agents.max_concurrent, 128);
}

#[test]
fn a_configured_agent_limit_is_kept() {
    let config: Config = toml::from_str("[agents]\nmax_concurrent = 4").unwrap();
    assert_eq!(config.agents.max_concurrent, 4);
}

#[test]
fn flush_on_exit_is_off_when_nothing_says_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "").unwrap();

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();

    assert!(!loaded.saved.flush_on_exit);
}
