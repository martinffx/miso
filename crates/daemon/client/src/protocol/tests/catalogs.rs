//! The catalogs of `opened` on the wire.

use super::*;

#[test]
fn opened_catalogs_with_skills_agents_and_rules_round_trip() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join(".agents/skills/review");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review code\nargument-hint: <path>\nuser-invocable: false\n---\nBody",
    )
    .unwrap();
    let agents = root.path().join(".miso/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("auditor.md"),
        "---\ndescription: Audits\ncolor: red\nmodel: openrouter/some/model\ntools: [read]\n---\nAudit it.",
    )
    .unwrap();
    let catalogs = Catalogs {
        skills: miso_core::skills::SkillCatalog::discover(
            None,
            root.path(),
            None,
            &miso_core::config::ToolLimits::default(),
        ),
        agents: miso_core::definitions::AgentCatalog::load(
            &root.path().join("miso.toml"),
            root.path(),
            &miso_core::config::ProviderTable::built_in(),
        ),
        permissions: miso_core::shell_permissions::PermissionsOverview::new(
            &["cargo test *".to_owned()],
            "/home/me/miso.toml".into(),
            vec!["/data".into()],
        )
        .with_config_mcp(&McpRules::lenient(vec![
            "docs/*".to_owned(),
            "not a rule".to_owned(),
        ])),
        ..Catalogs::default()
    };
    assert_eq!(
        catalogs.permissions.config_mcp.len(),
        1,
        "an invalid Config MCP Rule is skipped, as the Agent skips it"
    );
    assert!(catalogs.skills.get("review").is_some());
    assert!(catalogs.agents.get("auditor").is_some());
    let opened = Opened {
        session_id: Uuid::new_v4(),
        origin: test_origin(),
        catalogs: Box::new(catalogs),
    };

    let wire = serde_json::to_string(&opened).unwrap();

    assert_eq!(serde_json::from_str::<Opened>(&wire).unwrap(), opened);

    let mut previous = serde_json::to_value(&opened).unwrap();
    assert!(
        previous["catalogs"]["skills"]["skills"]["review"]
            .as_object_mut()
            .unwrap()
            .remove("source")
            .is_some()
    );
    let old: Opened = serde_json::from_value(previous).unwrap();
    assert_eq!(
        old.catalogs.skills.get("review").unwrap().source(),
        &miso_core::skills::SkillSource::User(None)
    );
}

#[test]
fn an_overview_without_mcp_rules_still_decodes() {
    let overview = miso_core::shell_permissions::PermissionsOverview::new(
        &["cargo test *".to_owned()],
        "/home/me/miso.toml".into(),
        vec!["/data".into()],
    );
    let mut wire = serde_json::to_value(&overview).unwrap();
    // What a build that predates MCP sends: the same object without the field.
    assert!(wire.as_object_mut().unwrap().remove("config_mcp").is_some());

    let decoded: miso_core::shell_permissions::PermissionsOverview =
        serde_json::from_value(wire).unwrap();

    assert_eq!(decoded, overview);
    assert!(decoded.config_mcp.is_empty());
}

#[test]
fn catalogs_carry_the_sandbox_status_over_the_wire() {
    for sandbox in [
        SandboxStatus::On(SandboxBackend::Seatbelt),
        SandboxStatus::On(SandboxBackend::Bubblewrap),
        SandboxStatus::Unavailable("bwrap was not found on PATH".into()),
        SandboxStatus::Off,
    ] {
        let catalogs = Catalogs {
            sandbox,
            ..Catalogs::default()
        };

        let wire = serde_json::to_string(&catalogs).unwrap();

        assert_eq!(serde_json::from_str::<Catalogs>(&wire).unwrap(), catalogs);
    }
}

#[test]
fn an_older_daemons_prompt_status_reads_as_on() {
    let status: SandboxStatus =
        serde_json::from_value(serde_json::json!({"Prompt": "Seatbelt"})).unwrap();

    assert_eq!(status, SandboxStatus::On(SandboxBackend::Seatbelt));
}

#[test]
fn catalogs_from_an_older_daemon_without_a_sandbox_status_read_as_off() {
    let mut wire = serde_json::to_value(Catalogs {
        sandbox: SandboxStatus::On(SandboxBackend::Seatbelt),
        ..Catalogs::default()
    })
    .unwrap();
    wire.as_object_mut().unwrap().remove("sandbox").unwrap();

    let catalogs: Catalogs = serde_json::from_value(wire).unwrap();

    assert_eq!(catalogs.sandbox, SandboxStatus::Off);
}
