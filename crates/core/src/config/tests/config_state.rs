use super::*;

fn load_state(contents: &str, env: &[(&str, &str)]) -> Result<LoadedConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    Config::load_with_state_from_env(
        &path,
        |key| {
            env.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        },
        &ModelNames::default(),
    )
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
            "openrouter/deepseek/deepseek-v4.1-flash-1214",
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
fn a_saved_claude_agent_model_is_the_effective_model() {
    let loaded = load_state("model = \"claude-agent/claude-opus-5-5\"\n", &[]).unwrap();
    assert_eq!(
        loaded.saved.model,
        "claude-agent/claude-opus-5-5".parse().unwrap()
    );
    assert_eq!(loaded.saved.model, loaded.config.model);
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
            decision_model: None,
            auto_approval: false,
            fullscreen: settings::default_fullscreen(),
            verbosity: Verbosity::Normal,
            cursor: CursorStyle::default(),
            flush_on_exit: false,
            sandbox_mode: SandboxMode::On,
            projects: Projects::new(),
            project_servers: Default::default(),
            disabled_servers: Default::default(),
        }
    );
}

#[test]
fn saved_defaults_without_a_file_value_are_the_defaults() {
    let saved = load_state("", &[]).unwrap().saved;
    assert_eq!(saved.log_level, "info");
    assert_eq!(saved.mode, CODE_MODE_ID);
    assert_eq!(saved.reasoning_effort, None);
    assert_eq!(saved.max_concurrent_agents.get(), 128);
    assert_eq!(saved.decision_model, None);
    assert!(!saved.auto_approval);
}

#[test]
fn saved_defaults_from_a_daemon_without_auto_approval_still_read() {
    let saved = load_state("", &[]).unwrap().saved;
    let mut wire = serde_json::to_value(&saved).unwrap();
    let fields = wire.as_object_mut().unwrap();
    fields.remove("auto_approval");
    fields.remove("decision_model");
    fields.remove("disabled_servers");

    let read: SavedDefaults = serde_json::from_value(wire).unwrap();

    assert_eq!(read, saved);
}

#[test]
fn saved_defaults_from_a_daemon_without_fullscreen_read_the_default() {
    let mut saved = load_state("", &[]).unwrap().saved;
    saved.fullscreen = !settings::default_fullscreen();
    let mut wire = serde_json::to_value(&saved).unwrap();
    wire.as_object_mut().unwrap().remove("fullscreen");

    let read: SavedDefaults = serde_json::from_value(wire).unwrap();

    assert_eq!(read.fullscreen, settings::default_fullscreen());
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
fn saved_defaults_keep_a_model_of_a_configured_profile() {
    let entry = "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n";
    let loaded = load_state(&format!("model = \"cf/llama-1\"\n\n{entry}"), &[]).unwrap();
    assert_eq!(loaded.config.model.to_string(), "cf/llama-1");
    assert_eq!(loaded.saved.model.to_string(), "cf/llama-1");

    let err = load_state("model = \"cf/llama-1\"\n", &[]).unwrap_err();
    assert!(
        err.to_string().contains("unsupported provider 'cf'"),
        "{err}"
    );
}

#[test]
fn env_provider_rescuing_an_unsupported_file_provider_still_loads() {
    let loaded = load_state(
        "provider = \"bogus\"\nmodel = \"gpt-5.5\"",
        &[("MISO_PROVIDER", "openrouter")],
    )
    .unwrap();
    assert_eq!(loaded.config.model.provider(), profile("openrouter"));
    // The file's profile is not in the Provider Table, so the saved model falls back to a default.
    assert_eq!(loaded.saved.model.provider(), profile("openrouter"));
    assert_eq!(loaded.env_locks[&SettingKey::Model].var, "MISO_PROVIDER");
}

#[test]
fn settings_report_when_they_apply() {
    use SettingKey::*;
    for key in [
        Theme,
        Model,
        Mode,
        ReasoningEffort,
        DecisionModel,
        AutoApproval,
        Cursor,
        CursorBlink,
    ] {
        assert!(!key.applies_on_restart(), "{key:?}");
    }
    for key in [
        LogLevel,
        MaxConcurrentAgents,
        GitTimeout,
        ToolLimit(self::ToolLimit::ReadLines),
        ShellRules,
        ReadRoots,
        Fullscreen,
        Verbosity,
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

#[test]
fn saved_defaults_from_a_daemon_without_flush_on_exit_leave_it_off() {
    let mut saved = load_state("flush_on_exit = true\n", &[]).unwrap().saved;
    assert!(saved.flush_on_exit);
    let mut wire = serde_json::to_value(&saved).unwrap();
    wire.as_object_mut().unwrap().remove("flush_on_exit");

    saved = serde_json::from_value(wire).unwrap();

    assert!(!saved.flush_on_exit);
}
