use super::*;
use crate::identity::Same;
use std::io::Write;
use std::num::NonZeroU64;

const OPERATIONAL_DEFAULTS: &[(&str, usize)] = &[
    ("arguments_bytes", 1048576),
    ("calls_per_turn", 32),
    ("concurrent_tools", 128),
    ("edit_source_bytes", 10485760),
    ("edit_result_bytes", 10485760),
    ("skill_source_bytes", 51200),
    ("materialization_output_bytes", 262144),
    ("read_source_bytes", 10485760),
    ("read_output_bytes", 51200),
    ("read_lines", 2000),
    ("read_line_chars", 2000),
    ("write_content_bytes", 1048576),
    ("shell_command_bytes", 4096),
    ("shell_default_timeout_ms", 120000),
    ("shell_max_timeout_ms", 600000),
    ("shell_drain_timeout_ms", 2000),
    ("shell_output_bytes", 4096),
    ("shell_live_output_bytes", 2048),
    ("shell_live_output_lines", 10),
    ("progress_queue_capacity", 16),
    ("progress_text_bytes", 2048),
    ("progress_data_bytes", 16384),
    ("scheduler_signal_capacity", 32),
    ("projection_tool_output_chars", 24000),
];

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
        ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-6.1-sol")
    );
    assert_eq!(config.mode, "code");
    assert_eq!(config.reasoning_effort, None);
    assert_eq!(config.file_reference_git_timeout_ms, 2_000);
    assert_eq!(config.tools.limits.arguments_bytes.get(), 1024 * 1024);
    assert_eq!(config.tools.limits.calls_per_turn.get(), 32);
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
fn agent_limits_default_and_validate() {
    let config = Config::default();
    assert_eq!(config.agents.max_concurrent, 4);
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
    let openai = models_for_provider(OPENAI_OAUTH_PROVIDER);
    assert_eq!(openai, models_for_provider(OPENAI_API_KEY_PROVIDER));
    assert_eq!(openai[0].to_string(), "openai/gpt-6-astra");
    assert!(openai.contains(&"openai/gpt-6.1-sol".parse().unwrap()));
    assert!(
        openai
            .iter()
            .all(|id| id.provider() == ProviderKind::OpenAi)
    );

    let openrouter = models_for_provider(OPENROUTER_PROVIDER);
    assert_eq!(openrouter[0].model(), "moonshotai/kimi-k3.1-pro");
    assert!(openrouter.contains(&"openrouter/moonshotai/kimi-k3".parse().unwrap()));
    assert!(openrouter.contains(&"openrouter/deepseek/deepseek-v4-pro-0813".parse().unwrap()));
    assert!(models_for_provider("unknown").is_empty());
}

fn parse_with_env_provider(
    contents: &str,
    env_provider: Option<&str>,
) -> Result<Config, ConfigError> {
    let mut table = contents.parse::<toml::Table>().unwrap();
    Config::parse_table(Path::new("miso.toml"), contents, &mut table, |key| {
        (key == "MISO_PROVIDER")
            .then(|| env_provider.map(str::to_string))
            .flatten()
    })
}

#[test]
fn env_provider_replaces_an_unsupported_provider_in_the_file() {
    let contents = "provider = \"anthropic\"\nmodel = \"m\"";

    let config = parse_with_env_provider(contents, Some(OPENROUTER_PROVIDER)).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenRouter, "m")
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
        ModelId::from_legacy(ProviderKind::OpenRouter, "openai/gpt-5.5")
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
fn load_from_missing_file_returns_defaults() {
    let tempdir = tempfile::tempdir().unwrap();
    let path = tempdir.path().join("miso.toml");

    let config = Config::load_from(&path).unwrap();

    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-6.1-sol")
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
    assert_eq!(config.model.provider(), ProviderKind::OpenAi);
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
    assert!(contents.contains("model = \"openai/gpt-6.1-sol\""));
    assert!(contents.contains("mode = \"code\""));
    assert!(contents.contains("file_reference_git_timeout_ms = 2000"));
    assert!(contents.contains("[tools.limits]"));
    assert!(contents.contains("arguments_bytes = 1048576"));
    assert!(!contents.contains("[providers."));
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-6.1-sol")
    );
    assert_eq!(config.mode, "code");
}

#[test]
fn env_values_override_file_values_for_supported_scalar_settings() {
    let mut config = Config {
        model: ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-5.5"),
        theme: "default".to_string(),
        log_level: "info".to_string(),
        mode: "code".to_string(),
        reasoning_effort: Some(Effort::Low),
        file_reference_git_timeout_ms: DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
        tools: ToolsConfig::default(),
        agents: AgentsConfig::default(),
        permissions: PermissionsConfig::default(),
    };

    config
        .apply_env_overrides_from(|key| match key {
            "MISO_THEME" => Some("catppuccin".to_string()),
            "MISO_LOG_LEVEL" => Some("debug".to_string()),
            "MISO_REASONING_EFFORT" => Some("high".to_string()),
            _ => None,
        })
        .unwrap();

    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-5.5")
    );
    assert_eq!(config.theme, "catppuccin");
    assert_eq!(config.log_level, "debug");
    assert_eq!(config.mode, "code");
    assert_eq!(config.reasoning_effort, Some(Effort::High));
}

#[test]
fn file_reference_git_timeout_must_be_positive() {
    let config: Config = toml::from_str(
        r#"
provider = "openai_oauth"
model = "openai/gpt-5.5"
mode = "code"
file_reference_git_timeout_ms = 0
"#,
    )
    .unwrap();

    assert!(matches!(config.validate(), Err(ConfigError::Validation(_))));
}

#[test]
fn unsupported_startup_mode_values_return_startup_errors() {
    let config = Config {
        mode: "missing".to_string(),
        ..Config::default()
    };

    let err = config
        .load_prompt_mode_registry(Path::new("/tmp/miso/miso.toml"))
        .unwrap_err();

    assert_eq!(
        err.to_string(),
        "unsupported mode 'missing'; configured modes: code, plan"
    );
}

#[test]
fn empty_startup_mode_values_return_startup_errors() {
    let config = Config {
        mode: "   ".to_string(),
        ..Config::default()
    };

    let err = config.validate().unwrap_err();

    assert_eq!(err.to_string(), "mode must not be empty");
}

#[test]
fn prompt_markdown_files_define_configured_modes() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let prompts_dir = tempdir.path().join("prompts");
    std::fs::create_dir(&prompts_dir).unwrap();
    std::fs::write(prompts_dir.join("review.md"), "# Review\n\nreview prompt").unwrap();
    std::fs::write(prompts_dir.join("debug.md"), "debug prompt").unwrap();
    std::fs::write(prompts_dir.join("notes.txt"), "ignored").unwrap();
    std::fs::write(&config_path, "mode = \"review\"\n").unwrap();

    let config = Config::load_from(&config_path).unwrap();
    let registry = config.load_prompt_mode_registry(&config_path).unwrap();

    let ids = registry
        .modes()
        .iter()
        .map(PromptMode::id)
        .collect::<Vec<_>>();
    assert_eq!(ids, ["code", "plan", "debug", "review"]);

    let debug = registry.get("debug").unwrap();
    assert_eq!(debug.label(), "debug");
    assert_eq!(debug.prompt(), "debug prompt\n");

    let review = registry.get("review").unwrap();
    assert_eq!(review.label(), "Review");
    assert_eq!(review.prompt(), "# Review\n\nreview prompt\n");
}

#[test]
fn startup_mode_without_matching_prompt_file_fails_startup() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    std::fs::write(&config_path, "mode = \"review\"\n").unwrap();

    let config = Config::load_from(&config_path).unwrap();
    let err = config.load_prompt_mode_registry(&config_path).unwrap_err();

    assert_eq!(
        err.to_string(),
        "unsupported mode 'review'; configured modes: code, plan"
    );
}

#[test]
fn removed_modes_config_returns_prompt_file_guidance() {
    let mut tmpfile = tempfile::NamedTempFile::new().unwrap();
    writeln!(tmpfile, "[modes.review]").unwrap();

    let err = Config::load_from(tmpfile.path()).unwrap_err();

    assert_eq!(
        err.to_string(),
        "config key 'modes' has been removed; add custom Modes as Markdown files under `prompts/<mode-id>.md` instead"
    );
}

#[cfg(unix)]
#[test]
fn symlink_prompt_paths_must_stay_within_prompts_directory() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let prompts_dir = tempdir.path().join("prompts");
    std::fs::create_dir(&prompts_dir).unwrap();
    std::fs::write(tempdir.path().join("outside.md"), "outside prompt").unwrap();
    std::os::unix::fs::symlink(
        tempdir.path().join("outside.md"),
        prompts_dir.join("review.md"),
    )
    .unwrap();

    let config = Config::default();

    let err = config.load_prompt_mode_registry(&config_path).unwrap_err();

    assert_eq!(
        err.to_string(),
        "prompt file for mode 'review' must stay within the prompts directory"
    );
}

#[cfg(unix)]
#[test]
fn prompt_directory_must_not_be_a_symlink() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let outside_dir = tempdir.path().join("outside-prompts");
    std::fs::create_dir(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("review.md"), "# Review\n\nreview prompt").unwrap();
    std::os::unix::fs::symlink(&outside_dir, tempdir.path().join("prompts")).unwrap();

    let err = Config::default()
        .load_prompt_mode_registry(&config_path)
        .unwrap_err();

    assert!(err.to_string().contains("prompt directory"));
    assert!(err.to_string().contains("must not be a symlink"));
}

#[test]
fn unsupported_provider_values_return_startup_errors() {
    // `provider` is now a `ProviderKind`, parsed exhaustively at TOML
    // deserialization time, so an unknown string is a parse-time error
    // rather than a runtime `validate()` check.
    let err = toml::from_str::<Config>(r#"provider = "anthropic""#).unwrap_err();

    assert!(
        err.to_string()
            .contains("unsupported provider 'anthropic'; supported providers: openai, openrouter"),
        "{err}"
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
fn log_path_prefers_xdg_state_home() {
    let path = log_path_from(
        Some(PathBuf::from("/tmp/xdg-state")),
        Some(PathBuf::from("/Users/tester")),
    );

    assert_eq!(path, PathBuf::from("/tmp/xdg-state/miso/miso.log"));
}

#[test]
fn log_path_falls_back_to_home_local_state() {
    let path = log_path_from(None, Some(PathBuf::from("/Users/tester")));

    assert_eq!(
        path,
        PathBuf::from("/Users/tester/.local/state/miso/miso.log")
    );
}

#[test]
fn legacy_openai_provider_names_parse_as_openai() {
    for raw in ["openai", "openai_oauth", "openai_api_key"] {
        assert_eq!(
            ProviderKind::parse(raw).unwrap(),
            ProviderKind::OpenAi,
            "{raw}"
        );
    }
    assert_eq!(ProviderKind::OpenAi.to_string(), "openai");
    assert_eq!(ProviderKind::OpenRouter.to_string(), "openrouter");
}

#[test]
fn model_id_parses_provider_prefix_and_keeps_the_rest_as_model() {
    let id: ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();

    assert_eq!(id.provider(), ProviderKind::OpenRouter);
    assert_eq!(id.model(), "moonshotai/kimi-k3");
}

#[test]
fn model_id_rejects_unknown_prefix_and_bare_model() {
    assert!("bedrock/opus-5.5".parse::<ModelId>().is_err());
    assert!("gpt-6.1-sol".parse::<ModelId>().is_err());
}

#[test]
fn model_id_display_round_trips_through_parse() {
    for raw in ["openai/gpt-6.1-sol", "openrouter/moonshotai/kimi-k3"] {
        let id: ModelId = raw.parse().unwrap();
        assert_eq!(id.to_string(), raw);
        assert_eq!(id.to_string().parse::<ModelId>().unwrap(), id);
    }
}

#[test]
fn model_id_serializes_as_a_string() {
    #[derive(Deserialize, serde::Serialize)]
    struct Holder {
        model: ModelId,
    }
    let holder: Holder = toml::from_str("model = \"openrouter/z-ai/glm-5.3\"").unwrap();
    assert_eq!(holder.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(
        toml::to_string(&holder).unwrap().trim(),
        "model = \"openrouter/z-ai/glm-5.3\""
    );
}

#[test]
fn model_id_from_legacy_pair_accepts_already_prefixed_models() {
    let openai = ModelId::from_legacy(ProviderKind::OpenAi, "openai/gpt-6.1-sol");
    assert_eq!(openai.to_string(), "openai/gpt-6.1-sol");

    let routed = ModelId::from_legacy(ProviderKind::OpenRouter, "openai/gpt-5.5");
    assert_eq!(routed.to_string(), "openrouter/openai/gpt-5.5");
    assert_eq!(routed.model(), "openai/gpt-5.5");
}

#[test]
fn model_id_from_legacy_keeps_openrouter_models_named_openrouter() {
    let auto = ModelId::from_legacy(ProviderKind::OpenRouter, "openrouter/auto");
    assert_eq!(auto.model(), "openrouter/auto");
    assert_eq!(auto.to_string(), "openrouter/openrouter/auto");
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
    // A blank model is no longer representable as a `ModelId`, so the rule is
    // enforced where the setting is parsed.
    let err = toml::from_str::<Config>("model = \"   \"").unwrap_err();
    assert!(err.to_string().contains("model must not be empty"), "{err}");

    let err = load_with_env("", &[("MISO_MODEL", "   ")]).unwrap_err();
    assert_eq!(err.to_string(), "model must not be empty");
}

#[test]
fn a_blank_model_after_the_provider_is_rejected() {
    assert!(matches!(
        "openai/   ".parse::<ModelId>(),
        Err(ModelIdError::EmptyModel(_))
    ));
}

#[test]
fn combined_model_and_provider_plus_bare_model_resolve_to_the_same_model_id() {
    let combined: Config = toml::from_str("model = \"openrouter/moonshotai/kimi-k3\"").unwrap();
    let legacy: Config =
        toml::from_str("provider = \"openrouter\"\nmodel = \"moonshotai/kimi-k3\"").unwrap();
    assert_eq!(combined.model, legacy.model);
    assert_eq!(combined.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(combined.model.model(), "moonshotai/kimi-k3");
}

#[test]
fn bare_model_without_provider_pairs_with_the_default_provider() {
    for raw in ["gpt-5.5", "moonshotai/kimi-k2.6"] {
        let config: Config = toml::from_str(&format!("model = \"{raw}\"")).unwrap();
        assert_eq!(
            config.model,
            ModelId::from_legacy(ProviderKind::OpenAi, raw)
        );
    }
}

#[test]
fn provider_without_model_keeps_the_default_model_for_that_provider() {
    let config: Config = toml::from_str("provider = \"openrouter\"").unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenRouter, "openai/gpt-6.1-sol")
    );
}

fn load_with_env(contents: &str, env: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_from_env(&path, |key| {
        env.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_string())
    })
}

#[test]
fn env_overrides_resolve_provider_and_model_as_before() {
    // A bare MISO_MODEL keeps the configured provider.
    let config = load_with_env("", &[("MISO_MODEL", "gpt-5.5")]).unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenAi, "gpt-5.5")
    );

    // A combined MISO_MODEL names its own provider.
    let config = load_with_env("", &[("MISO_MODEL", "openrouter/z-ai/glm-5.3")]).unwrap();
    assert_eq!(config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(config.model.model(), "z-ai/glm-5.3");

    // Both env vars together pair as the legacy two-key form.
    let config = load_with_env(
        "",
        &[
            ("MISO_PROVIDER", OPENROUTER_PROVIDER),
            ("MISO_MODEL", "moonshotai/kimi-k2.6"),
        ],
    )
    .unwrap();
    assert_eq!(
        config.model,
        ModelId::from_legacy(ProviderKind::OpenRouter, "moonshotai/kimi-k2.6")
    );
}

#[test]
fn env_model_does_not_flip_a_file_configured_provider() {
    let file = "provider = \"openrouter\"\nmodel = \"moonshotai/kimi-k2.6\"";

    let config = load_with_env(file, &[("MISO_MODEL", "openai/gpt-5.5")]).unwrap();
    assert_eq!(config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(config.model.model(), "openai/gpt-5.5");

    let config = load_with_env(file, &[("MISO_MODEL", "x")]).unwrap();
    assert_eq!(config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(config.model.model(), "x");
}

#[test]
fn env_provider_alone_keeps_the_default_model_string() {
    let config = load_with_env("", &[("MISO_PROVIDER", OPENROUTER_PROVIDER)]).unwrap();
    assert_eq!(config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(config.model.model(), "openai/gpt-6.1-sol");
}

#[test]
fn removed_projection_tool_input_chars_key_still_loads() {
    let config: Config =
        toml::from_str("[tools.limits]\nprojection_tool_input_chars = 8000").unwrap();
    config.validate().unwrap();
    assert_eq!(config.tools.limits, ToolLimits::default());
}

#[test]
fn permissions_shell_parses_from_toml() {
    let config: Config =
        toml::from_str("[permissions]\nshell = [\"cargo test *\", \"npm  run *\", \"make\"]")
            .unwrap();
    // Config keeps the text; the app wiring turns it into rules.
    assert_eq!(
        config.permissions.shell,
        ["cargo test *", "npm  run *", "make"]
    );
    config.validate().unwrap();
}

#[test]
fn absent_permissions_section_defaults_empty() {
    let config: Config = toml::from_str("model = \"openai/gpt-5.5\"").unwrap();
    assert!(config.permissions.shell.is_empty());
    assert_eq!(config.permissions, PermissionsConfig::default());
    assert!(Config::default().permissions.shell.is_empty());

    let empty_section: Config = toml::from_str("[permissions]").unwrap();
    assert!(empty_section.permissions.shell.is_empty());
}

#[test]
fn wrongly_typed_permissions_config_is_rejected_with_span() {
    // Type errors are raised while deserializing, so the TOML span snippet names the offending
    // line, as with the nonzero tool limits.
    for bad in ["shell = \"cargo test *\"", "shell = [1]"] {
        let err = toml::from_str::<Config>(&format!("[permissions]\n{bad}")).unwrap_err();
        assert!(err.to_string().contains(bad), "{bad}: {err}");
    }
}

#[test]
fn unusable_configured_rules_are_dropped_not_fatal() {
    use crate::agent::shell_permissions::{
        MAX_PERMISSION_RULE_BYTES, MAX_SESSION_PERMISSION_RULES,
    };

    let oversized = "a".repeat(MAX_PERMISSION_RULE_BYTES + 1);
    let too_many = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| format!("\"cmd{n}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let config: Config = toml::from_str(&format!(
        "[permissions]\nshell = [\"cargo * test\", \"\", \"* test\", \"{oversized}\", \"make *\", {too_many}]"
    ))
    .expect("the file still loads");
    let kept: Vec<String> =
        crate::agent::shell_permissions::ShellRules::lenient(config.permissions.shell)
            .iter()
            .map(ToString::to_string)
            .collect();
    assert_eq!(kept.len(), MAX_SESSION_PERMISSION_RULES);
    assert_eq!(kept[0], "make *");
}

#[test]
fn default_config_scaffold_omits_permissions() {
    let contents = default_config_toml();
    assert!(!contents.contains("permissions"), "{contents}");
    let config: Config = toml::from_str(contents).unwrap();
    assert!(config.permissions.shell.is_empty());
}

#[test]
fn read_roots_keep_their_text_and_resolve_to_existing_directories_only() {
    use crate::agent::workspace_scope::ReadRoot;

    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().display().to_string();
    let config: Config = toml::from_str(&format!(
        "[permissions]\nread_roots = [{text:?}, \"relative/dir\", \"/no/such/dir/anywhere\"]"
    ))
    .unwrap();
    assert_eq!(config.permissions.read_roots.len(), 3);

    // A stale or relative entry is skipped, not fatal.
    let roots = ReadRoot::resolve_all(&config.permissions.read_roots);
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].path(), std::fs::canonicalize(dir.path()).unwrap());

    assert!(toml::from_str::<Config>("[permissions]\nread_roots = [5]").is_err());
    assert!(Config::default().permissions.read_roots.is_empty());
}

fn load_state(contents: &str, env: &[(&str, &str)]) -> Result<LoadedConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from_env(&path, |key| {
        env.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_string())
    })
}

#[test]
fn each_env_override_locks_its_key_with_its_value() {
    let cases = [
        ("MISO_THEME", "dracula", SettingKey::Theme, "dracula"),
        (
            "MISO_MODEL",
            "openrouter/qwen/qwen3.8-27b",
            SettingKey::Model,
            "openrouter/qwen/qwen3.8-27b",
        ),
        (
            "MISO_PROVIDER",
            "openrouter",
            SettingKey::Model,
            "openrouter/openai/gpt-6.1-sol",
        ),
        ("MISO_LOG_LEVEL", "debug", SettingKey::LogLevel, "debug"),
        ("RUST_LOG", "miso=trace", SettingKey::LogLevel, "miso=trace"),
        (
            "MISO_REASONING_EFFORT",
            "high",
            SettingKey::ReasoningEffort,
            "high",
        ),
    ];
    for (var, raw, key, value) in cases {
        let loaded = load_state("", &[(var, raw)]).unwrap();
        assert_eq!(loaded.env_locks.len(), 1, "{var}");
        let lock = &loaded.env_locks[&key];
        assert_eq!((lock.var, lock.value.as_str()), (var, value), "{var}");
    }
}

#[test]
fn no_env_overrides_means_no_locks() {
    assert!(load_state("", &[]).unwrap().env_locks.is_empty());
}

#[test]
fn rust_log_wins_the_log_level_lock() {
    let loaded = load_state("", &[("MISO_LOG_LEVEL", "debug"), ("RUST_LOG", "warn")]).unwrap();
    assert_eq!(loaded.env_locks[&SettingKey::LogLevel].var, "RUST_LOG");
}

#[test]
fn saved_defaults_ignore_env_overrides() {
    let file = "theme = \"gruvbox\"\nmodel = \"openai/gpt-6-luna\"\nmode = \"plan\"\nlog_level = \"warn\"\nreasoning_effort = \"low\"\n[agents]\nmax_concurrent = 2\n";
    let env = [
        ("MISO_THEME", "dracula"),
        ("MISO_MODEL", "openrouter/qwen/qwen3.8-27b"),
        ("MISO_LOG_LEVEL", "debug"),
        ("MISO_REASONING_EFFORT", "high"),
    ];
    let loaded = load_state(file, &env).unwrap();
    assert_eq!(loaded.config.theme, "dracula");
    assert_eq!(loaded.config.reasoning_effort, Some(Effort::High));
    assert_eq!(
        loaded.saved,
        SavedDefaults {
            theme: "gruvbox".into(),
            model: "openai/gpt-6-luna".parse().unwrap(),
            mode: "plan".into(),
            reasoning_effort: Some(Effort::Low),
            log_level: "warn".into(),
            max_concurrent_agents: NonZeroUsize::new(2).unwrap(),
            file_reference_git_timeout_ms: NonZeroU64::new(2000).unwrap(),
            tool_limits: ToolLimits::default(),
            shell_rules: Vec::new(),
            read_roots: Vec::new(),
        }
    );
}

#[test]
fn saved_defaults_without_a_file_value_are_the_defaults() {
    let saved = load_state("", &[]).unwrap().saved;
    assert_eq!(saved.log_level, "info");
    assert_eq!(saved.mode, CODE_MODE_ID);
    assert_eq!(saved.reasoning_effort, None);
    assert_eq!(saved.max_concurrent_agents.get(), 4);
}

#[test]
fn log_level_filter_strings_still_load() {
    let loaded = load_state("log_level = \"miso=debug,info\"", &[]).unwrap();
    assert_eq!(loaded.config.log_level, "miso=debug,info");
    assert_eq!(loaded.saved.log_level, "miso=debug,info");
}

#[test]
fn zero_max_concurrent_is_still_rejected() {
    let err = load_state("[agents]\nmax_concurrent = 0", &[]).unwrap_err();
    assert!(err.to_string().contains("max_concurrent"), "{err}");
}

#[test]
fn env_provider_rescuing_an_unsupported_file_provider_still_loads() {
    let loaded = load_state(
        "provider = \"bogus\"\nmodel = \"gpt-5.5\"",
        &[("MISO_PROVIDER", "openrouter")],
    )
    .unwrap();
    assert_eq!(loaded.config.model.provider(), ProviderKind::OpenRouter);
    assert_eq!(loaded.saved.model.model(), "gpt-5.5");
    assert_eq!(loaded.env_locks[&SettingKey::Model].var, "MISO_PROVIDER");
}

#[test]
fn only_log_level_and_max_concurrent_apply_on_restart() {
    use SettingKey::*;
    for key in [Theme, Model, Mode, ReasoningEffort] {
        assert!(!key.applies_on_restart(), "{key:?}");
    }
    for key in [
        LogLevel,
        MaxConcurrentAgents,
        GitTimeout,
        ToolLimit(self::ToolLimit::ReadLines),
        ShellRules,
        ReadRoots,
    ] {
        assert!(key.applies_on_restart(), "{key:?}");
    }
}

#[test]
fn config_state_is_same_only_for_shared_arcs() {
    let loaded = load_state("", &[]).unwrap();
    let state = ConfigState::new(loaded.saved, loaded.env_locks, Path::new("/tmp/miso.toml"));
    assert!(state.same(&state.clone()));
    let rebuilt = ConfigState::new(
        (*state.saved).clone(),
        (*state.env_locks).clone(),
        Path::new("/tmp/miso.toml"),
    );
    assert_eq!(state, rebuilt);
    assert!(!state.same(&rebuilt));
}

fn model(raw: &str) -> ModelId {
    raw.parse().unwrap()
}

fn all_settings() -> Vec<(Setting, &'static str)> {
    vec![
        (Setting::Theme("dracula".into()), "theme = \"dracula\""),
        (
            Setting::Model(model("openrouter/some-model")),
            "model = \"openrouter/some-model\"",
        ),
        (Setting::Mode("plan".into()), "mode = \"plan\""),
        (
            Setting::ReasoningEffort(Some(Effort::High)),
            "reasoning_effort = \"high\"",
        ),
        (Setting::LogLevel("debug".into()), "log_level = \"debug\""),
        (
            Setting::MaxConcurrentAgents(NonZeroUsize::new(7).unwrap()),
            "max_concurrent = 7",
        ),
        (
            Setting::GitTimeout(NonZeroU64::new(1500).unwrap()),
            "file_reference_git_timeout_ms = 1500",
        ),
        (
            Setting::ToolLimit(ToolLimit::ReadLines, NonZeroUsize::new(77).unwrap()),
            "read_lines = 77",
        ),
        (
            Setting::ShellRules(vec!["cargo test *".into(), "ls".into()]),
            "shell = [\"cargo test *\", \"ls\"]",
        ),
        (
            Setting::ReadRoots(vec!["~/code/other".into()]),
            "read_roots = [\"~/code/other\"]",
        ),
    ]
}

#[test]
fn edit_set_writes_each_key_with_its_data_model_value() {
    for (setting, line) in all_settings() {
        let out = edit::set(default_config_toml(), &setting).unwrap();
        assert!(out.contains(line), "{setting:?}: {out}");
    }
}

#[test]
fn edit_set_keeps_comments_and_key_order() {
    let doc =
        "# top\nmode = \"code\" # inline\n\n# before theme\ntheme = \"x\"\nlog_level = \"info\"\n";
    let out = edit::set(doc, &Setting::Theme("dracula".into())).unwrap();
    assert_eq!(
        out,
        "# top\nmode = \"code\" # inline\n\n# before theme\ntheme = \"dracula\"\nlog_level = \"info\"\n"
    );
}

#[test]
fn edit_set_keeps_the_edited_keys_trailing_comment() {
    let out = edit::set(
        "theme = \"x\" # mine\n[agents]\nmax_concurrent = 2 # cap\n",
        &Setting::Theme("dracula".into()),
    )
    .unwrap();
    assert_eq!(
        out,
        "theme = \"dracula\" # mine\n[agents]\nmax_concurrent = 2 # cap\n"
    );
    let out = edit::set(
        &out,
        &Setting::MaxConcurrentAgents(std::num::NonZeroUsize::new(3).unwrap()),
    )
    .unwrap();
    assert!(out.contains("max_concurrent = 3 # cap"), "{out}");
}

#[test]
fn edit_set_rejects_a_non_table_agents_key() {
    for doc in ["agents = 5\n", "[[agents]]\nmax_concurrent = 2\n"] {
        let err = edit::set(
            doc,
            &Setting::MaxConcurrentAgents(std::num::NonZeroUsize::new(3).unwrap()),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Validation(_)), "{doc}: {err}");
    }
}

#[test]
fn edit_set_creates_agents_table_when_missing() {
    let out = edit::set(
        "mode = \"code\"\n",
        &Setting::MaxConcurrentAgents(NonZeroUsize::new(2).unwrap()),
    )
    .unwrap();
    let table: toml::Table = out.parse().unwrap();
    assert_eq!(table["agents"]["max_concurrent"].as_integer(), Some(2));
}

#[test]
fn edit_set_removes_reasoning_effort_for_none() {
    let out = edit::set(
        "reasoning_effort = \"low\"\nmode = \"code\"\n",
        &Setting::ReasoningEffort(None),
    )
    .unwrap();
    assert_eq!(out, "mode = \"code\"\n");
}

#[test]
fn edit_set_model_removes_legacy_provider_key() {
    let out = edit::set(
        "provider = \"openrouter\"\nmodel = \"gpt-5.5\"\n",
        &Setting::Model(model("openai/gpt-6.1-sol")),
    )
    .unwrap();
    assert!(!out.contains("provider"), "{out}");
    assert!(out.contains("model = \"openai/gpt-6.1-sol\""), "{out}");
}

#[test]
fn config_file_save_round_trips_every_setting_through_load() {
    for (setting, _) in all_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("miso.toml");
        edit::save(&path, &setting).unwrap();
        let saved = Config::load_with_state_from(&path).unwrap().saved;
        match setting {
            Setting::Theme(v) => assert_eq!(saved.theme, v),
            Setting::Model(v) => assert_eq!(saved.model, v),
            Setting::Mode(v) => assert_eq!(saved.mode, v),
            Setting::ReasoningEffort(v) => assert_eq!(saved.reasoning_effort, v),
            Setting::LogLevel(v) => assert_eq!(saved.log_level, v),
            Setting::MaxConcurrentAgents(v) => assert_eq!(saved.max_concurrent_agents, v),
            Setting::GitTimeout(v) => assert_eq!(saved.file_reference_git_timeout_ms, v),
            Setting::ToolLimit(limit, v) => assert_eq!(saved.tool_limits.get(limit), v),
            Setting::ShellRules(v) => assert_eq!(saved.shell_rules, v),
            Setting::ReadRoots(v) => assert_eq!(saved.read_roots, v),
        }
    }
}

#[test]
fn config_file_save_model_over_legacy_provider_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "provider = \"openrouter\"\nmodel = \"gpt-5.5\"\n").unwrap();
    let target = model("openai/gpt-6.1-sol");
    edit::save(&path, &Setting::Model(target.clone())).unwrap();
    assert_eq!(
        Config::load_with_state_from(&path).unwrap().saved.model,
        target
    );
}

#[test]
fn config_file_save_returns_parse_error_and_leaves_file_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "mode = = broken\n").unwrap();
    let err = edit::save(&path, &Setting::Mode("plan".into())).unwrap_err();
    assert!(
        matches!(err, ConfigError::ParseError(ref p, _) if *p == path),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mode = = broken\n");
}

#[cfg(unix)]
#[test]
fn config_file_save_fails_in_a_read_only_directory() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "mode = \"code\"\n").unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = edit::save(&path, &Setting::Mode("plan".into()));
    let writable = std::fs::write(dir.path().join("probe"), "").is_ok();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    if writable {
        return; // running as a user that ignores directory permissions
    }
    assert!(matches!(result, Err(ConfigError::WriteError(..))));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mode = \"code\"\n");
}

#[cfg(unix)]
#[test]
fn config_file_save_through_symlink_keeps_link_and_edits_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.toml");
    let link = dir.path().join("miso.toml");
    std::fs::write(&target, "# keep\nmode = \"code\"\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    edit::save(&link, &Setting::Mode("plan".into())).unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "# keep\nmode = \"plan\"\n"
    );
    assert_eq!(
        Config::load_with_state_from(&link).unwrap().saved.mode,
        "plan"
    );
}

#[test]
fn edit_save_returns_the_saved_defaults_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let saved = edit::save(&path, &Setting::Mode("plan".into())).unwrap();
    assert_eq!(saved, Config::load_with_state_from(&path).unwrap().saved);
}

#[test]
fn edit_set_reports_a_parse_error_for_broken_toml() {
    let err = edit::set("mode = = broken\n", &Setting::Mode("plan".into())).unwrap_err();
    assert!(matches!(err, ConfigError::ParseError(..)), "{err}");
}

#[cfg(unix)]
#[test]
fn edit_save_through_dangling_symlink_keeps_link_and_creates_target() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("miso.toml");
    std::os::unix::fs::symlink("real.toml", &link).unwrap();
    edit::save(&link, &Setting::Mode("plan".into())).unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let written = std::fs::read_to_string(dir.path().join("real.toml")).unwrap();
    assert!(written.contains("mode = \"plan\""), "{written}");
}

#[cfg(unix)]
#[test]
fn edit_save_new_file_gets_umask_permissions_not_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    edit::save(&path, &Setting::Mode("plan".into())).unwrap();
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "").unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), mode(&plain));
}

#[cfg(unix)]
#[test]
fn edit_save_fails_on_a_read_only_file_and_leaves_it_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "mode = \"code\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let err = edit::save(&path, &Setting::Mode("plan".into())).unwrap_err();
    assert!(
        matches!(err, ConfigError::WriteError(_, ref e) if e.kind() == std::io::ErrorKind::PermissionDenied),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mode = \"code\"\n");
}

#[test]
fn edit_set_model_keeps_the_comment_above_the_removed_provider() {
    let out = edit::set(
        "# which backend\nprovider = \"openrouter\"\nmodel = \"gpt-5.5\"\n",
        &Setting::Model(model("openai/gpt-6.1-sol")),
    )
    .unwrap();
    assert!(out.contains("# which backend\nmodel = "), "{out}");
    assert!(!out.contains("provider"), "{out}");
}

#[test]
fn edit_set_default_effort_keeps_the_comment_above_the_removed_key() {
    let out = edit::set(
        "mode = \"code\"\n# how hard to think\nreasoning_effort = \"high\"\n",
        &Setting::ReasoningEffort(None),
    )
    .unwrap();
    assert!(out.contains("# how hard to think"), "{out}");
    assert!(!out.contains("reasoning_effort"), "{out}");
}

#[test]
fn edit_set_default_effort_keeps_the_comment_above_a_following_table() {
    let out = edit::set(
        "# effort\nreasoning_effort = \"high\"\n\n[agents]\nmax_concurrent = 2\n",
        &Setting::ReasoningEffort(None),
    )
    .unwrap();
    assert!(out.starts_with("# effort\n"), "{out}");
    assert!(out.contains("[agents]"), "{out}");
}

#[test]
fn edit_set_rejects_a_max_concurrent_that_does_not_fit_i64() {
    let err = edit::set("", &Setting::MaxConcurrentAgents(NonZeroUsize::MAX)).unwrap_err();
    assert!(matches!(err, ConfigError::Validation(_)), "{err}");
}

#[test]
fn effective_log_filter_prefers_rust_log_then_miso_log_level_then_file() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        }
    };
    let both = &[("MISO_LOG_LEVEL", "debug"), ("RUST_LOG", "warn")];
    assert_eq!(
        effective_log_filter("info", env(both)),
        ("warn".to_owned(), Some("RUST_LOG"))
    );
    assert_eq!(
        effective_log_filter("info", env(&both[..1])),
        ("debug".to_owned(), Some("MISO_LOG_LEVEL"))
    );
    assert_eq!(
        effective_log_filter("info", env(&[])),
        ("info".to_owned(), None)
    );
}

#[test]
fn tool_limit_names_and_groups_cover_every_field_in_group_order() {
    let defaults = ToolLimits::default();
    let mut names: Vec<_> = ToolLimit::ALL.iter().map(|l| l.as_str()).collect();
    for (name, value) in OPERATIONAL_DEFAULTS {
        let pos = names.iter().position(|n| n == name).expect(name);
        names.remove(pos);
        let limit = ToolLimit::ALL.iter().find(|l| l.as_str() == *name).unwrap();
        assert_eq!(defaults.get(*limit).get(), *value, "{name}");
    }
    assert!(names.is_empty());
    let groups: Vec<_> = ToolLimit::ALL.iter().map(|l| l.group()).collect();
    let mut order: Vec<_> = groups.clone();
    order.dedup();
    assert_eq!(order, ["Read", "Edit", "Shell", "Calls", "Other"]);
    assert_eq!(
        SettingKey::ToolLimit(ToolLimit::ReadLines).to_string(),
        "tools.limits.read_lines"
    );
}

#[test]
fn edit_set_creates_missing_tables_for_nested_and_permission_keys() {
    let out = edit::set(
        "mode = \"code\"\n",
        &Setting::ToolLimit(ToolLimit::ShellOutputBytes, NonZeroUsize::new(9).unwrap()),
    )
    .unwrap();
    let table: toml::Table = out.parse().unwrap();
    assert_eq!(
        table["tools"]["limits"]["shell_output_bytes"].as_integer(),
        Some(9)
    );
    let out = edit::set("mode = \"code\"\n", &Setting::ShellRules(vec!["ls".into()])).unwrap();
    assert_eq!(
        SavedDefaults::from_file(&out.parse().unwrap()).shell_rules,
        ["ls"]
    );
}

#[test]
fn edit_set_keeps_comments_around_new_keys() {
    let doc = "# top\nfile_reference_git_timeout_ms = 2000 # git\n[tools.limits]\nread_lines = 5 # lines\n[permissions]\n# rules\nshell = [\"a\"] # mine\n";
    let out = edit::set(doc, &Setting::GitTimeout(NonZeroU64::new(9).unwrap())).unwrap();
    let out = edit::set(
        &out,
        &Setting::ToolLimit(ToolLimit::ReadLines, NonZeroUsize::new(6).unwrap()),
    )
    .unwrap();
    let out = edit::set(&out, &Setting::ShellRules(vec!["a".into(), "b".into()])).unwrap();
    assert_eq!(
        out,
        "# top\nfile_reference_git_timeout_ms = 9 # git\n[tools.limits]\nread_lines = 6 # lines\n[permissions]\n# rules\nshell = [\"a\", \"b\"] # mine\n"
    );
}
