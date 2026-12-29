use super::*;

#[test]
fn env_values_override_file_values_for_supported_scalar_settings() {
    let mut config = Config {
        model: ModelId::from_legacy(profile("openai"), "openai/gpt-5.5"),
        theme: "default".to_string(),
        log_level: "info".to_string(),
        mode: "code".to_string(),
        reasoning_effort: Some(Effort::Low),
        file_reference_git_timeout_ms: DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
        tools: ToolsConfig::default(),
        agents: AgentsConfig::default(),
        permissions: PermissionsConfig::default(),
        spinner_verbs: SpinnerVerbs::default(),
        claude_code_prompt: true,
        fullscreen: settings::default_fullscreen(),
        verbosity: Verbosity::Normal,
        cursor: CursorStyle::default(),
        keymap: crate::keymap::Keymap::default(),
        providers: ProviderTable::built_in(),
        mcp: McpConfig::default(),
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
        ModelId::from_legacy(profile("openai"), "openai/gpt-5.5")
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

    let config = Config::load_from(&config_path, &ModelNames::default()).unwrap();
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

    let config = Config::load_from(&config_path, &ModelNames::default()).unwrap();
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

    let err = Config::load_from(tmpfile.path(), &ModelNames::default()).unwrap_err();

    assert_eq!(
        err.to_string(),
        "config key 'modes' has been removed; add custom Modes as Markdown files under `prompts/<mode-id>.md` instead"
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_prompt_file_outside_the_prompts_directory_loads() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let prompts_dir = tempdir.path().join("prompts");
    std::fs::create_dir(&prompts_dir).unwrap();
    std::fs::write(
        tempdir.path().join("outside.md"),
        "# Review\n\nreview prompt",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        tempdir.path().join("outside.md"),
        prompts_dir.join("review.md"),
    )
    .unwrap();

    let registry = Config::default()
        .load_prompt_mode_registry(&config_path)
        .unwrap();

    assert_eq!(registry.get("review").unwrap().label(), "Review");
    assert!(registry.diagnostics().is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlinked_prompts_directory_loads() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let outside_dir = tempdir.path().join("outside-prompts");
    std::fs::create_dir(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("review.md"), "# Review\n\nreview prompt").unwrap();
    std::os::unix::fs::symlink(&outside_dir, tempdir.path().join("prompts")).unwrap();

    let registry = Config::default()
        .load_prompt_mode_registry(&config_path)
        .unwrap();

    assert_eq!(registry.get("review").unwrap().label(), "Review");
}

#[cfg(unix)]
#[test]
fn an_unreadable_prompt_file_is_skipped_and_reported() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let prompts_dir = tempdir.path().join("prompts");
    std::fs::create_dir(&prompts_dir).unwrap();
    std::fs::write(prompts_dir.join("review.md"), "# Review\n\nreview prompt").unwrap();
    std::os::unix::fs::symlink(
        tempdir.path().join("missing.md"),
        prompts_dir.join("broken.md"),
    )
    .unwrap();

    let registry = Config::default()
        .load_prompt_mode_registry(&config_path)
        .unwrap();

    assert!(registry.get("review").is_some());
    assert!(registry.get("broken").is_none());
    assert_eq!(registry.diagnostics().len(), 1);
    assert_eq!(
        registry.diagnostics()[0].path,
        prompts_dir.join("broken.md")
    );
}

#[cfg(unix)]
#[test]
fn a_startup_mode_whose_prompt_file_was_skipped_fails_startup() {
    let tempdir = tempfile::tempdir().unwrap();
    let config_path = tempdir.path().join("miso.toml");
    let prompts_dir = tempdir.path().join("prompts");
    std::fs::create_dir(&prompts_dir).unwrap();
    std::os::unix::fs::symlink(
        tempdir.path().join("missing.md"),
        prompts_dir.join("review.md"),
    )
    .unwrap();
    let config = Config {
        mode: "review".to_string(),
        ..Config::default()
    };

    let err = config.load_prompt_mode_registry(&config_path).unwrap_err();

    assert_eq!(
        err.to_string(),
        "unsupported mode 'review'; configured modes: code, plan"
    );
}

#[test]
fn unsupported_provider_values_return_startup_errors() {
    for raw in ["anthropic", "cloudflare"] {
        let err = toml::from_str::<Config>(&format!(r#"provider = "{raw}""#)).unwrap_err();
        let message = err.to_string();

        assert!(
            message.contains(&format!(
                "unsupported provider '{raw}'; supported providers: openai, openrouter, claude-agent"
            )),
            "{err}"
        );
        assert!(message.contains("[providers.<name>]"), "{err}");
    }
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
