use super::resolve_definition;
use miso_core::config::{ModelId, ProviderId};
use miso_core::definitions::{AgentCatalog, AgentDefinition};
use miso_core::instructions::InstructionSet;
use miso_core::prompt::{PromptMode, PromptModeRegistry};
use miso_core::types::{CallSettings, Effort};
use miso_tools::ToolRegistry;

const YAML: &str = "---\ndescription: Reviews code\nprovider: openrouter\nmodel: some/model\nreasoning_effort: high\ntools: [read_file]\n---\nReview carefully.\n";

#[test]
fn an_external_child_cannot_enforce_a_tool_list_or_a_restricted_mode() {
    let restricted = AgentDefinition::parse("review", YAML).unwrap();
    let general = AgentCatalog::default();
    let general = general.get("general").unwrap();
    let resolve = |mode: &str, definition: &AgentDefinition| {
        let mode = PromptModeRegistry::built_in().get(mode).unwrap().clone();
        resolve_definition(
            definition,
            &CallSettings::default(),
            &mode,
            &InstructionSet::default(),
            &ToolRegistry::default(),
        )
        .external_prompt(definition, "Inspect")
    };
    assert!(resolve("code", &restricted).is_err());
    assert!(resolve("plan", general).is_err());
    assert_eq!(resolve("code", general).unwrap(), "Inspect");
}

#[test]
fn child_settings_inherit_and_snapshot_without_parent_history() {
    use miso_core::instructions::{InstructionFile, InstructionScope, InstructionSet};
    use miso_core::prompt::{PromptMode, SystemContext};
    use miso_core::types::CallSettings;
    use miso_tools::ToolRegistry;
    let catalog = AgentCatalog::default();
    let mut settings = CallSettings {
        model: "openai/parent-model".parse().unwrap(),
        reasoning_effort: Some(Effort::High),
    };
    let mut mode = PromptMode::new("code", "Code", "parent prompt").unwrap();
    let mut instructions = InstructionSet::new(vec![InstructionFile::new(
        InstructionScope::Global,
        "AGENTS.md",
        "loaded instructions",
    )]);
    let workspace = tempfile::tempdir().unwrap();
    let mut registry = ToolRegistry::default();
    registry
        .register_all(
            miso_tools::file_tools(workspace.path(), &miso_core::config::ToolLimits::default())
                .unwrap(),
        )
        .unwrap();
    let child = resolve_definition(
        catalog.get("general").unwrap(),
        &settings,
        &mode,
        &instructions,
        &registry,
    );
    assert_eq!(child.call_settings.model.provider().as_str(), "openai");
    assert_eq!(child.call_settings, settings);
    assert_eq!(child.mode.id(), mode.id());
    assert_eq!(child.mode.label(), mode.label());
    assert!(child.mode.prompt().contains("## Making progress"));
    assert!(
        child
            .mode
            .prompt()
            .contains("concurrently on the same branch")
    );
    assert!(
        child
            .mode
            .prompt()
            .contains("Never revert, overwrite or clean up another agent's changes")
    );
    assert!(!child.mode.prompt().contains("parent prompt"));
    assert_eq!(child.instructions, instructions);
    assert_eq!(
        child.tools.definitions().collect::<Vec<_>>(),
        registry.definitions().collect::<Vec<_>>()
    );
    let mut restricted = catalog.get("general").unwrap().clone();
    restricted.tools = Some(vec![]);
    assert_eq!(
        resolve_definition(&restricted, &settings, &mode, &instructions, &registry)
            .tools
            .definitions()
            .count(),
        0
    );
    settings.model = "openai/changed".parse().unwrap();
    settings.reasoning_effort = None;
    mode = PromptMode::new("plan", "Plan", "changed").unwrap();
    instructions = InstructionSet::default();
    assert_ne!(child.call_settings, settings);
    assert_ne!(child.mode, mode);
    assert_ne!(child.instructions, instructions);
    assert!(
        SystemContext::from_prompt_body_and_instructions(child.mode.prompt(), &child.instructions)
            .rendered()
            .contains("loaded instructions")
    );
}

#[test]
fn custom_settings_override_only_supplied_values_and_keep_plan_ceiling() {
    use miso_core::instructions::{InstructionFile, InstructionScope, InstructionSet};
    use miso_core::prompt::{PromptMode, SystemContext};
    use miso_core::types::CallSettings;
    use miso_tools::ToolRegistry;
    let settings = CallSettings {
        model: "openai/parent-model".parse().unwrap(),
        reasoning_effort: Some(Effort::High),
    };
    let mode = PromptMode::new("plan", "Plan", "parent mode text").unwrap();
    let instructions = InstructionSet::new(vec![InstructionFile::new(
        InstructionScope::Global,
        "AGENTS.md",
        "loaded instructions",
    )]);
    let definition = AgentDefinition::parse(
        "review",
        "---\ndescription: review\nmodel: child-model\n---\ncustom prompt",
    )
    .unwrap();
    let child = resolve_definition(
        &definition,
        &settings,
        &mode,
        &instructions,
        &ToolRegistry::default(),
    );
    assert_eq!(child.call_settings.model.provider().as_str(), "openai");
    assert_eq!(
        child.call_settings.model,
        "openai/child-model".parse().unwrap()
    );
    assert_eq!(child.call_settings.reasoning_effort, Some(Effort::High));
    assert_eq!(child.mode.id(), "plan");
    let context =
        SystemContext::from_prompt_body_and_instructions(child.mode.prompt(), &child.instructions);
    let (_, after_role) = context.rendered().split_once("custom prompt").unwrap();
    let (_, after_restriction) = after_role.split_once("Stay in planning-only mode").unwrap();
    assert!(after_restriction.contains("loaded instructions"));
    assert!(!context.rendered().contains("parent mode text"));
    let definition = AgentDefinition::parse("review", &YAML.replace("high", "low")).unwrap();
    let child = resolve_definition(
        &definition,
        &settings,
        &mode,
        &instructions,
        &ToolRegistry::default(),
    );
    assert_eq!(child.call_settings.model.provider().as_str(), "openrouter");
    assert_eq!(
        child.call_settings.model,
        "openrouter/some/model".parse().unwrap()
    );
    assert_eq!(child.call_settings.reasoning_effort, Some(Effort::Low));
}

#[test]
fn model_resolves_from_combined_or_provider_plus_bare_forms() {
    let combined = AgentDefinition::parse(
        "review",
        "---\ndescription: d\nmodel: openrouter/some/model\n---\nbody",
    )
    .unwrap();
    let paired = AgentDefinition::parse("review", YAML).unwrap();
    assert_eq!(combined.model, paired.model);
    let child = resolve_definition(
        &combined,
        &CallSettings {
            model: "openai/parent-model".parse().unwrap(),
            reasoning_effort: None,
        },
        &PromptMode::new("code", "Code", "p").unwrap(),
        &InstructionSet::default(),
        &ToolRegistry::default(),
    );
    assert_eq!(
        child.call_settings.model,
        "openrouter/some/model".parse().unwrap()
    );
}

#[test]
fn bare_model_inherits_the_parent_provider() {
    let definition = AgentDefinition::parse(
        "review",
        "---\ndescription: d\nmodel: child-model\n---\nbody",
    )
    .unwrap();
    for parent in [
        ProviderId::new("openai").unwrap(),
        ProviderId::new("openrouter").unwrap(),
    ] {
        let child = resolve_definition(
            &definition,
            &CallSettings {
                model: ModelId::from_legacy(parent.clone(), "parent-model"),
                reasoning_effort: None,
            },
            &PromptMode::new("code", "Code", "p").unwrap(),
            &InstructionSet::default(),
            &ToolRegistry::default(),
        );
        assert_eq!(
            child.call_settings.model,
            ModelId::from_legacy(parent, "child-model")
        );
    }
}

#[test]
fn combined_model_pins_its_provider_under_an_openrouter_parent() {
    // Deliberate: a combined `<provider>/<model>` ID pins its provider,
    // while a bare slashless model inherits the parent's.
    let resolve = |model: &str| {
        resolve_definition(
            &AgentDefinition::parse(
                "review",
                &format!("---\ndescription: d\nmodel: {model}\n---\nbody"),
            )
            .unwrap(),
            &CallSettings {
                model: "openrouter/parent-model".parse().unwrap(),
                reasoning_effort: None,
            },
            &PromptMode::new("code", "Code", "p").unwrap(),
            &InstructionSet::default(),
            &ToolRegistry::default(),
        )
    };

    let pinned = resolve("openai/x");
    assert_eq!(pinned.call_settings.model.provider().as_str(), "openai");
    assert_eq!(pinned.call_settings.model.model(), "x");

    let inherited = resolve("x");
    assert_eq!(
        inherited.call_settings.model.provider().as_str(),
        "openrouter"
    );
    assert_eq!(inherited.call_settings.model.model(), "x");
}

#[test]
fn claude_agent_provider_with_its_own_prefixed_model_is_not_doubled() {
    let definition = AgentDefinition::parse(
        "review",
        "---\ndescription: d\nprovider: claude-agent\nmodel: claude-agent/opus\n---\nbody",
    )
    .unwrap();
    let child = resolve_definition(
        &definition,
        &CallSettings {
            model: "openai/parent-model".parse().unwrap(),
            reasoning_effort: None,
        },
        &PromptMode::new("code", "Code", "p").unwrap(),
        &InstructionSet::default(),
        &ToolRegistry::default(),
    );
    assert_eq!(child.call_settings.model.to_string(), "claude-agent/opus");
}

#[test]
fn openrouter_model_named_openrouter_auto_is_kept_whole() {
    let definition = AgentDefinition::parse(
        "review",
        "---\ndescription: d\nprovider: openrouter\nmodel: openrouter/auto\n---\nbody",
    )
    .unwrap();
    let child = resolve_definition(
        &definition,
        &CallSettings {
            model: "openai/parent-model".parse().unwrap(),
            reasoning_effort: None,
        },
        &PromptMode::new("code", "Code", "p").unwrap(),
        &InstructionSet::default(),
        &ToolRegistry::default(),
    );
    assert_eq!(child.call_settings.model.model(), "openrouter/auto");
    assert_eq!(
        child.call_settings.model,
        "openrouter/openrouter/auto".parse().unwrap()
    );
}
