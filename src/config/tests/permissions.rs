use super::*;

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
    let roots = ReadRoot::resolve_all(
        &config.permissions.read_roots,
        &crate::project::ClientEnv::capture(),
    );
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].path(), std::fs::canonicalize(dir.path()).unwrap());

    assert!(toml::from_str::<Config>("[permissions]\nread_roots = [5]").is_err());
    assert!(Config::default().permissions.read_roots.is_empty());
}

#[test]
fn permissions_mcp_parses_from_toml_and_defaults_empty() {
    let config: Config =
        toml::from_str("[permissions]\nmcp = [\"context7/*\", \"github/get_issue\"]").unwrap();
    assert_eq!(config.permissions.mcp, ["context7/*", "github/get_issue"]);
    config.validate().unwrap();
    assert!(Config::default().permissions.mcp.is_empty());
    assert!(toml::from_str::<Config>("[permissions]\nmcp = \"docs/*\"").is_err());
}

#[test]
fn an_invalid_mcp_rule_is_skipped_and_the_rest_still_apply() {
    use crate::agent::mcp_permissions::McpRules;

    let config: Config = toml::from_str(
        "[permissions]\nmcp = [\"docs\", \"a__b/tool\", \"docs/\", \"docs/*\", \"docs/*\", \"github/get_issue\"]",
    )
    .expect("the file still loads");
    let kept: Vec<String> = McpRules::lenient(config.permissions.mcp)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(kept, ["docs/*", "github/get_issue"]);
}
