use super::*;

fn model(raw: &str) -> ModelId {
    raw.parse().unwrap()
}

fn all_settings() -> Vec<(Setting, &'static str)> {
    let quiet = Setting::Verbosity(Verbosity::Quiet);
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
        (
            Setting::DecisionModel(Some(model("openai/gpt-6-luna"))),
            "decision_model = \"openai/gpt-6-luna\"",
        ),
        (Setting::AutoApproval(true), "auto_approval = true"),
        (Setting::Fullscreen(true), "fullscreen = true"),
        (Setting::Fullscreen(false), "fullscreen = false"),
        (quiet, "verbosity = \"quiet\""),
        (Setting::Cursor(CursorShape::Bar), "cursor = \"bar\""),
        (Setting::CursorBlink(false), "cursor_blink = false"),
        (Setting::FlushOnExit(true), "flush_on_exit = true"),
        (Setting::FlushOnExit(false), "flush_on_exit = false"),
        (
            Setting::SandboxMode(SandboxMode::Off),
            "[sandbox]\nmode = \"off\"",
        ),
        (
            Setting::ProjectTrust(
                TrustKey::new(Path::new("/work/app")).unwrap(),
                DirectoryTrust::Trusted,
            ),
            "[projects.\"/work/app\"]\ntrust = \"trusted\"",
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
        edit::save(
            &path,
            &setting,
            &ProviderTable::built_in(),
            &ModelNames::default(),
            &Default::default(),
        )
        .unwrap();
        let saved = Config::load_with_state_from(&path, &ModelNames::default())
            .unwrap()
            .saved;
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
            Setting::DecisionModel(v) => assert_eq!(saved.decision_model, v),
            Setting::AutoApproval(v) => assert_eq!(saved.auto_approval, v),
            Setting::Fullscreen(v) => assert_eq!(saved.fullscreen, v),
            Setting::Verbosity(v) => assert_eq!(saved.verbosity, v),
            Setting::Cursor(v) => assert_eq!(saved.cursor.shape, v),
            Setting::CursorBlink(v) => assert_eq!(saved.cursor.blink, v),
            Setting::FlushOnExit(v) => assert_eq!(saved.flush_on_exit, v),
            Setting::SandboxMode(v) => assert_eq!(saved.sandbox_mode, v),
            Setting::ProjectTrust(key, trust) => assert_eq!(saved.projects[&key], trust),
            Setting::ProjectServers(key, decision) => {
                assert_eq!(saved.project_servers[&key], decision);
            }
            Setting::McpServerEnabled(name, enabled) => {
                assert_eq!(!saved.disabled_servers.contains(&name), enabled);
            }
        }
    }
}

#[test]
fn config_file_save_model_over_legacy_provider_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "provider = \"openrouter\"\nmodel = \"gpt-5.5\"\n").unwrap();
    let target = model("openai/gpt-6.1-sol");
    edit::save(
        &path,
        &Setting::Model(target.clone()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        Config::load_with_state_from(&path, &ModelNames::default())
            .unwrap()
            .saved
            .model,
        target
    );
}

#[test]
fn config_file_save_round_trips_a_configured_model_id_with_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(
        &path,
        "# the model in use\nmodel = \"openai/gpt-6.2-sol\"\n\n# my gateway\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    let target: ModelId = "cf/llama-1".parse().unwrap();

    edit::save(
        &path,
        &Setting::Model(target.clone()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();

    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(
        contents.contains("# the model in use\nmodel = \"cf/llama-1\""),
        "{contents}"
    );
    assert!(
        contents.contains("# my gateway\n[providers.cf]"),
        "{contents}"
    );
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert_eq!(loaded.config.model, target);
    assert_eq!(loaded.saved.model, target);
}

#[test]
fn config_file_save_with_model_names_resolves_a_configured_profiles_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(
        &path,
        "# my gateway\nprovider = \"cf\"\n\n# gateway details\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\n",
    )
    .unwrap();
    let model_names = ModelNames::new(std::collections::BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]));

    let raw: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
    let configured =
        ProviderTable::parse(raw.get("providers").and_then(toml::Value::as_table)).unwrap();

    let saved = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &configured,
        &model_names,
        &Default::default(),
    )
    .unwrap();

    assert_eq!(saved.model.to_string(), "cf/alpha");
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(
        contents.contains("# my gateway\nprovider = \"cf\""),
        "{contents}"
    );
    assert!(
        contents.contains("# gateway details\n[providers.cf]"),
        "{contents}"
    );
}

#[test]
fn config_file_save_returns_parse_error_and_leaves_file_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "mode = = broken\n").unwrap();
    let err = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap_err();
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
    let result = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    );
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
    edit::save(
        &link,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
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
        Config::load_with_state_from(&link, &ModelNames::default())
            .unwrap()
            .saved
            .mode,
        "plan"
    );
}

#[test]
fn edit_save_returns_the_saved_defaults_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let saved = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        saved,
        Config::load_with_state_from(&path, &ModelNames::default())
            .unwrap()
            .saved
    );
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
    edit::save(
        &link,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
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
    edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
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
    let err = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap_err();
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
        SavedDefaults::from_file(
            &out.parse().unwrap(),
            &ProviderTable::built_in(),
            &ModelNames::default()
        )
        .shell_rules,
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

#[test]
fn edit_set_removes_decision_model_for_none_preserving_comments() {
    let out = edit::set(
        "mode = \"code\"\n# reviewer model\ndecision_model = \"openai/gpt-6-luna\"\nauto_approval = true\n",
        &Setting::DecisionModel(None),
    )
    .unwrap();
    assert!(
        out.contains("# reviewer model\nauto_approval = true"),
        "{out}"
    );
    assert!(!out.contains("decision_model"), "{out}");
}

#[test]
fn config_file_save_decision_model_none_and_auto_approval_false_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(
        &path,
        "# keep\ndecision_model = \"openai/gpt-6-luna\"\nauto_approval = true\n",
    )
    .unwrap();

    let saved = edit::save(
        &path,
        &Setting::DecisionModel(None),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(saved.decision_model, None);
    assert!(saved.auto_approval);
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(contents.contains("# keep"), "{contents}");
    assert!(!contents.contains("decision_model"), "{contents}");

    let saved = edit::save(
        &path,
        &Setting::AutoApproval(false),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(!saved.auto_approval);
    let loaded = Config::load_with_state_from(&path, &ModelNames::default())
        .unwrap()
        .saved;
    assert_eq!(loaded.decision_model, None);
    assert!(!loaded.auto_approval);
}

#[test]
fn config_file_save_rejects_an_unconfigured_decision_model_provider_and_leaves_the_file_unchanged()
{
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let original = "# keep\nmode = \"code\"\n";
    std::fs::write(&path, original).unwrap();

    let err = edit::save(
        &path,
        &Setting::DecisionModel(Some(model("cf/llama-1"))),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap_err();

    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("unsupported provider 'cf'")),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn config_file_save_auto_approval_true_without_decision_model_round_trips_saved_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let saved = edit::save(
        &path,
        &Setting::AutoApproval(true),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(saved.auto_approval);
    assert_eq!(saved.decision_model, None);

    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert!(loaded.saved.auto_approval);
}

fn cf_table() -> ProviderTable {
    let raw: toml::Table = toml::from_str(
        "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    ProviderTable::parse(Some(&raw)).unwrap()
}

#[test]
fn config_file_save_decision_model_on_a_profile_in_the_passed_table_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(
        &path,
        "mode = \"code\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();

    edit::save(
        &path,
        &Setting::DecisionModel(Some(model("cf/llama-1"))),
        &cf_table(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();

    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("decision_model = \"cf/llama-1\"")
    );
}

#[test]
fn config_file_save_defaults_a_file_model_whose_profile_the_passed_table_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(
        &path,
        "model = \"cf/llama-1\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();

    let saved = edit::save(
        &path,
        &Setting::Mode("plan".into()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();

    assert_eq!(saved.model, Config::default().model);
}

fn server_name(raw: &str) -> crate::mcp_permissions::ServerName {
    raw.to_owned().try_into().unwrap()
}

fn disabled_after(doc: &str) -> Vec<String> {
    let table: toml::Table = doc.parse().unwrap();
    let saved =
        SavedDefaults::from_file(&table, &ProviderTable::built_in(), &ModelNames::default());
    let mut names: Vec<String> = saved
        .disabled_servers
        .iter()
        .map(|name| name.as_str().to_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn disabling_a_server_writes_enabled_false_and_keeps_the_rest() {
    let doc = "# top\n[mcp.servers.docs]\n# how to reach it\nurl = \"https://x.test\" # inline\ntools = [\"a\"]\n";
    let out = edit::set(doc, &Setting::McpServerEnabled(server_name("docs"), false)).unwrap();
    assert!(out.contains("enabled = false"), "{out}");
    assert!(out.contains("# top"), "{out}");
    assert!(out.contains("# how to reach it"), "{out}");
    assert!(out.contains("url = \"https://x.test\" # inline"), "{out}");
    assert!(out.contains("tools = [\"a\"]"), "{out}");
    assert_eq!(disabled_after(&out), ["docs"]);
}

#[test]
fn enabling_a_server_changes_only_the_value() {
    let name = server_name("docs");
    for doc in [
        "[mcp.servers.docs]\nurl = \"https://x.test\"\n# why off\nenabled = false # for now\ntools = [\"a\"]\n\n[mcp.servers.other]\ncommand = \"x\"\n",
        "[mcp.servers.docs]\ncommand = \"x\"\n# why off\nenabled = false\nenv.A = \"1\"\n",
        "[mcp.servers.docs]\nurl = \"https://x.test\"\n# why off\nenabled = false\n",
        "[mcp.servers]\n# the docs\ndocs.url = \"https://x.test\"\n# why off\ndocs.enabled = false # for now\n",
        "[mcp.servers]\ndocs = { enabled = false, url = \"https://x.test\" } # inline\n",
        "[mcp.servers]\ndocs = {\n  url = \"https://x.test\",\n  # why off\n  enabled = false, # for now\n}\n",
    ] {
        let on = edit::set(doc, &Setting::McpServerEnabled(name.clone(), true)).unwrap();
        assert_eq!(on, doc.replace("enabled = false", "enabled = true"));
        assert_eq!(disabled_after(&on), Vec::<String>::new());
    }
}

#[test]
fn enabling_a_server_that_does_not_say_enabled_changes_nothing() {
    let doc = "[mcp.servers.docs]\nurl = \"https://x.test\"\n";
    for name in ["docs", "missing"] {
        let out = edit::set(doc, &Setting::McpServerEnabled(server_name(name), true)).unwrap();
        assert_eq!(out, doc);
    }
}

#[test]
fn the_server_setting_has_its_own_key_with_no_restart() {
    let setting = Setting::McpServerEnabled(server_name("docs"), false);
    assert_eq!(setting.key(), SettingKey::McpServers);
    assert!(!SettingKey::McpServers.applies_on_restart());
    assert_eq!(SettingKey::McpServers.to_string(), "mcp.servers");
}

#[test]
fn saving_a_disabled_server_publishes_it_in_the_saved_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "[mcp.servers.docs]\nurl = \"https://x.test\"\n").unwrap();
    let saved = edit::save(
        &path,
        &Setting::McpServerEnabled(server_name("docs"), false),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(saved.disabled_servers.contains(&server_name("docs")));
}

#[test]
fn an_inline_or_dotted_server_can_be_disabled_and_enabled() {
    let name = server_name("docs");
    for doc in [
        "[mcp.servers]\ndocs = { url = \"https://x.test\" }\n",
        "mcp = { servers = { docs = { url = \"https://x.test\" } } }\n",
        "mcp.servers.docs.url = \"https://x.test\"\n",
        "[mcp.servers]\ndocs.url = \"https://x.test\"\n",
    ] {
        let off = edit::set(doc, &Setting::McpServerEnabled(name.clone(), false)).unwrap();
        assert_eq!(disabled_after(&off), ["docs"], "{off}");
        let on = edit::set(&off, &Setting::McpServerEnabled(name.clone(), true)).unwrap();
        assert!(on.contains("enabled = true"), "{on}");
        assert!(on.contains("url = \"https://x.test\""), "{on}");
        on.parse::<toml::Table>().unwrap();
        assert_eq!(disabled_after(&on), Vec::<String>::new());
    }
}

/// Saves a shell default timeout of 1,000,000 ms, above the default maximum, over `contents`.
fn save_long_shell_timeout(contents: &str) -> (Result<(), ConfigError>, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, contents).unwrap();
    let saved = edit::save(
        &path,
        &Setting::ToolLimit(
            ToolLimit::ShellDefaultTimeoutMs,
            NonZeroUsize::new(1_000_000).unwrap(),
        ),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    );
    (saved.map(drop), std::fs::read_to_string(&path).unwrap())
}

#[test]
fn config_file_save_refuses_a_change_that_would_stop_miso_starting() {
    let contents = "# mine\nmode = \"code\"\n";
    let (saved, after) = save_long_shell_timeout(contents);
    let err = saved.unwrap_err();
    assert!(
        matches!(&err, ConfigError::Validation(message) if message.contains("shell_max_timeout_ms")),
        "{err}"
    );
    assert_eq!(after, contents);
}

#[test]
fn config_file_save_still_edits_a_file_that_already_needs_an_env_override() {
    let (saved, after) = save_long_shell_timeout("provider = \"gone\"\n");
    saved.unwrap();
    assert!(
        after.contains("shell_default_timeout_ms = 1000000"),
        "{after}"
    );
}

fn project_settings() -> [Setting; 2] {
    let key = TrustKey::new(Path::new("/work/app")).unwrap();
    [
        Setting::ProjectTrust(key.clone(), DirectoryTrust::Trusted),
        Setting::ProjectServers(
            key,
            ProjectServerDecision {
                answer: ServerAnswer::Approved,
                hash: FileHash::of(b"{}"),
            },
        ),
    ]
}

#[test]
fn a_project_decision_is_saved_into_header_dotted_and_inline_projects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    for doc in [
        "[projects.\"/work/app\"]\ntrust = \"untrusted\"\n",
        "[projects.\"/other\"]\ntrust = \"trusted\"\n",
        "projects.\"/work/app\".trust = \"untrusted\"\n",
        "projects.\"/other\".trust = \"trusted\"\n",
        "[projects]\n\"/other\".trust = \"trusted\"\n",
        "projects = {}\n",
        "projects = { \"/other\" = { trust = \"trusted\" } }\n",
        "projects = { \"/work/app\" = { trust = \"untrusted\" } }\n",
    ] {
        for setting in project_settings() {
            std::fs::write(&path, doc).unwrap();
            let saved = edit::save(
                &path,
                &setting,
                &ProviderTable::built_in(),
                &ModelNames::default(),
                &Default::default(),
            )
            .unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            match setting {
                Setting::ProjectTrust(key, trust) => {
                    assert_eq!(saved.projects.get(&key), Some(&trust), "{doc}{text}");
                }
                Setting::ProjectServers(key, decision) => {
                    assert_eq!(
                        saved.project_servers.get(&key),
                        Some(&decision),
                        "{doc}{text}"
                    );
                }
                other => unreachable!("{other:?}"),
            }
            if doc.contains("/other") {
                let other = TrustKey::new(Path::new("/other")).unwrap();
                assert_eq!(
                    saved.projects.get(&other),
                    Some(&DirectoryTrust::Trusted),
                    "{doc}{text}"
                );
            }
        }
    }
}

#[test]
fn a_project_decision_is_saved_into_inline_projects_with_a_trailing_comma() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    let other = TrustKey::new(Path::new("/other")).unwrap();
    for doc in [
        "projects = { \"/other\" = { trust = \"trusted\" }, }\n",
        "projects = {\n  \"/other\" = { trust = \"trusted\" }, # c\n}\n",
    ] {
        for setting in project_settings() {
            std::fs::write(&path, doc).unwrap();
            let saved = edit::save(
                &path,
                &setting,
                &ProviderTable::built_in(),
                &ModelNames::default(),
                &Default::default(),
            )
            .unwrap();
            match setting {
                Setting::ProjectTrust(key, trust) => {
                    assert_eq!(saved.projects.get(&key), Some(&trust), "{doc}");
                }
                Setting::ProjectServers(key, decision) => {
                    assert_eq!(saved.project_servers.get(&key), Some(&decision), "{doc}");
                }
                other => unreachable!("{other:?}"),
            }
            assert_eq!(
                saved.projects.get(&other),
                Some(&DirectoryTrust::Trusted),
                "{doc}"
            );
        }
    }
}

#[test]
fn a_tool_limit_is_saved_into_inline_tools_without_a_limits_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("miso.toml");
    std::fs::write(&path, "tools = { other = 1, }\n").unwrap();
    let saved = edit::save(
        &path,
        &Setting::ToolLimit(ToolLimit::ReadLines, NonZeroUsize::new(6).unwrap()),
        &ProviderTable::built_in(),
        &ModelNames::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(saved.tool_limits.get(ToolLimit::ReadLines).get(), 6);
    let loaded = Config::load_with_state_from(&path, &ModelNames::default()).unwrap();
    assert_eq!(loaded.saved.tool_limits, saved.tool_limits);
}
