use crate::slash::picker::PickerItem;
use miso_core::config::{
    LEGACY_OPENAI_PROVIDER, ModelId, ModelNames, ProviderId, ProviderKind, ProviderTable,
};

pub(crate) use miso_core::prompt::ModeCatalogEntry;

/// The slash picker's rows. Built-in rows are recorded as they are built, so the picker
/// decides "run or insert" from its own catalog and not by re-parsing the row text.
pub(crate) struct CommandCatalog {
    pub items: Vec<PickerItem>,
    pub builtins: std::collections::HashSet<String>,
}

pub(crate) fn command_catalog(skills: &miso_core::skills::SkillCatalog) -> CommandCatalog {
    let mut items: Vec<_> = miso_core::command::registry::commands()
        .iter()
        .map(|command| {
            PickerItem::new(
                command.name,
                format!("/{}", command.name),
                command.description,
            )
        })
        .collect();
    let builtins = items.iter().map(|item| item.value.clone()).collect();
    items.extend(
        skills
            .skills()
            .filter(|skill| skill.metadata().user_invocable)
            .map(|skill| {
                let metadata = skill.metadata();
                let name = miso_core::command::registry::skill_command_name(&metadata.name);
                let label = match metadata.argument_hint.as_deref() {
                    Some(hint) => format!("/{name} {hint}"),
                    None => format!("/{name}"),
                };
                PickerItem::new(name, label, &metadata.description)
            }),
    );
    CommandCatalog { items, builtins }
}

/// The model as the picker catalog spells it: OpenAI entries carry their `openai/` prefix,
/// every other profile's entries (OpenRouter, claude-agent and configured ones) are the model as typed.
pub fn picker_model_name(model: &ModelId) -> String {
    let provider = model.provider();
    if provider.as_str() == LEGACY_OPENAI_PROVIDER {
        model.to_string()
    } else {
        model.model().to_string()
    }
}

/// The Model IDs a Provider Profile lists: the names of its models.dev mapping, then its extra
/// models, each group alphabetically by model name.
pub(crate) fn profile_models(
    provider: &ProviderId,
    providers: &ProviderTable,
    model_names: &ModelNames,
) -> Vec<ModelId> {
    let Some(kind) = ProviderKind::resolve(provider, providers) else {
        return Vec::new();
    };
    kind.model_names(providers, model_names)
        .into_iter()
        .map(|name| ModelId::from_legacy(provider.clone(), &name))
        .collect()
}

/// The Model Picker rows for `provider`. A row's value is the full Model ID, so a pick is parsed
/// back with `FromStr`; its label is the model as the picker shows it. `active_model` is the
/// current model as the picker spells it, added when it is not one of the provider's models.
pub(crate) fn model_picker_items(
    provider: &ProviderId,
    providers: &ProviderTable,
    model_names: &ModelNames,
    active_model: &str,
) -> Vec<PickerItem> {
    let mut models = profile_models(provider, providers, model_names)
        .iter()
        .map(|model| (model.to_string(), picker_model_name(model)))
        .collect::<Vec<_>>();

    if !active_model.trim().is_empty() && !models.iter().any(|(_, label)| label == active_model) {
        let value = ModelId::from_legacy(provider.clone(), active_model).to_string();
        models.push((value, active_model.to_string()));
    }

    models
        .into_iter()
        .map(|(value, label)| {
            let is_current = label == active_model;
            PickerItem::new(
                value,
                label,
                if is_current {
                    "Current session model"
                } else {
                    "Available model"
                },
            )
            .current(is_current)
        })
        .collect()
}

pub(crate) fn theme_catalog(active_theme: &str) -> Vec<PickerItem> {
    [
        ("default", "Default runtime theme"),
        ("catppuccin", "Catppuccin Mocha theme"),
        ("dracula", "Dracula theme"),
        ("gruvbox", "Gruvbox theme"),
        ("solarized", "Solarized theme"),
    ]
    .into_iter()
    .map(|(value, description)| {
        let is_current = if value == "default" {
            active_theme.is_empty() || active_theme == "default"
        } else {
            value == active_theme
        };
        PickerItem::new(value, value, description).current(is_current)
    })
    .collect()
}

pub(crate) fn mode_catalog(modes: &[ModeCatalogEntry], active_mode: &str) -> Vec<PickerItem> {
    modes
        .iter()
        .map(|mode| {
            let is_current = mode.id == active_mode;
            PickerItem::new(
                mode.id.clone(),
                mode.label.clone(),
                if is_current {
                    "Current prompt mode"
                } else {
                    "Available prompt mode"
                },
            )
            .current(is_current)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::config::{
        Config, OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER,
    };
    use std::collections::BTreeMap;

    fn test_names() -> ModelNames {
        ModelNames::new(BTreeMap::from([
            (
                "openai".to_string(),
                vec![
                    "gpt-6.2-sol".to_string(),
                    "gpt-6.2-astra".to_string(),
                    "gpt-6-luna".to_string(),
                ],
            ),
            (
                "openrouter".to_string(),
                vec![
                    "moonshotai/kimi-k3.1-pro".to_string(),
                    "moonshotai/kimi-k3".to_string(),
                    "anthropic/claude-fable-5.2".to_string(),
                    "deepseek/deepseek-v4.1-flash-1214".to_string(),
                ],
            ),
        ]))
    }

    fn test_table() -> ProviderTable {
        ProviderTable::built_in()
    }

    fn provider_id(name: &str) -> ProviderId {
        ProviderId::from_spelling(name).unwrap()
    }

    #[test]
    fn claude_agent_lists_the_anthropic_models_of_the_cache() {
        let names = ModelNames::new(BTreeMap::from([(
            "anthropic".to_string(),
            vec![
                "claude-opus-5-5".to_string(),
                "claude-haiku-5-5".to_string(),
            ],
        )]));
        let items = model_picker_items(&provider_id("claude-agent"), &test_table(), &names, "");
        let values: Vec<_> = items.iter().map(|item| item.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "claude-agent/claude-haiku-5-5",
                "claude-agent/claude-opus-5-5"
            ]
        );
    }

    #[test]
    fn openai_profiles_include_gpt_6_2_sol() {
        let (table, names) = (test_table(), test_names());
        for provider in [OPENAI_OAUTH_PROVIDER, OPENAI_API_KEY_PROVIDER] {
            let models =
                model_picker_items(&provider_id(provider), &table, &names, "openai/gpt-6.2-sol");
            assert!(models.iter().any(|item| item.value == "openai/gpt-6.2-sol"));
        }
    }

    #[test]
    fn openrouter_includes_kimi_k3() {
        let (table, names) = (test_table(), test_names());
        let models = model_picker_items(
            &provider_id(OPENROUTER_PROVIDER),
            &table,
            &names,
            "moonshotai/kimi-k3",
        );
        assert!(models.iter().any(|item| {
            item.value == "openrouter/moonshotai/kimi-k3" && item.label == "moonshotai/kimi-k3"
        }));
    }

    #[test]
    fn current_model_is_included_when_missing_from_defaults() {
        let (table, names) = (test_table(), test_names());
        let models = model_picker_items(
            &provider_id(OPENAI_OAUTH_PROVIDER),
            &table,
            &names,
            "custom/model",
        );
        assert!(
            models
                .iter()
                .any(|item| item.label == "custom/model" && item.current)
        );
    }

    #[test]
    fn built_ins_list_every_models_dev_model_alphabetically() {
        let (table, names) = (test_table(), test_names());
        let openai = model_picker_items(&provider_id("openai"), &table, &names, "");
        let labels: Vec<_> = openai.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "openai/gpt-6-luna",
                "openai/gpt-6.2-astra",
                "openai/gpt-6.2-sol",
            ]
        );
        let openrouter = model_picker_items(&provider_id("openrouter"), &table, &names, "");
        let labels: Vec<_> = openrouter.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "anthropic/claude-fable-5.2",
                "deepseek/deepseek-v4.1-flash-1214",
                "moonshotai/kimi-k3",
                "moonshotai/kimi-k3.1-pro",
            ]
        );
    }

    #[test]
    fn a_configured_profile_lists_its_mapping_then_its_extra_models() {
        let config: Config = toml::from_str(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\", \"extra/a\"]\n",
        )
        .unwrap();
        let names = ModelNames::new(BTreeMap::from([(
            "dev".to_string(),
            vec!["zeta".to_string(), "alpha".to_string()],
        )]));
        let items = model_picker_items(&provider_id("cf"), &config.providers, &names, "alpha");
        let labels: Vec<_> = items.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["alpha", "zeta", "extra/a", "extra/b"]);
        assert_eq!(items[0].value, "cf/alpha");
        assert!(items[0].current);
    }

    #[test]
    fn blank_cached_model_names_produce_no_model_picker_rows() {
        let config: Config = toml::from_str(
            "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\n",
        )
        .unwrap();
        let names = ModelNames::new(std::collections::BTreeMap::from([(
            "dev".to_string(),
            vec!["".to_string(), "   ".to_string()],
        )]));

        let rows = model_picker_items(&provider_id("cf"), &config.providers, &names, "");

        assert!(rows.is_empty());
    }

    #[test]
    fn an_empty_cache_gives_an_empty_list_and_the_configured_default() {
        let config: Config = toml::from_str(
            "provider = \"cf\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
        )
        .unwrap();
        let empty = ModelNames::default();
        assert!(
            model_picker_items(&provider_id("cf"), &config.providers, &empty, "").is_empty(),
            "a configured profile with no cached models and no active model lists nothing"
        );
        assert_eq!(
            config.model,
            Config::default().model,
            "with no cached models the configured profile keeps the configured default"
        );
    }

    #[test]
    fn theme_catalog_contains_configured_themes() {
        let themes = theme_catalog("default");
        let values = themes
            .iter()
            .map(|item| item.value.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            values,
            vec!["default", "catppuccin", "dracula", "gruvbox", "solarized"]
        );
    }

    #[test]
    fn empty_theme_name_marks_default_as_current() {
        let themes = theme_catalog("");
        let current = themes.iter().find(|item| item.current).unwrap();
        assert_eq!(current.value, "default");
    }

    #[test]
    fn mode_catalog_preserves_order_and_marks_current() {
        let modes = vec![
            ModeCatalogEntry::new("code", "Code"),
            ModeCatalogEntry::new("plan", "Plan"),
            ModeCatalogEntry::new("review", "Review"),
        ];

        let items = mode_catalog(&modes, "plan");

        assert_eq!(
            items
                .iter()
                .map(|item| item.value.as_str())
                .collect::<Vec<_>>(),
            ["code", "plan", "review"]
        );
        assert_eq!(
            items.iter().find(|item| item.current).unwrap().value,
            "plan"
        );
    }
    /// A Skill catalog in a temp dir: `review` (hint `<path>`), `help` and `hidden` (not
    /// user-invocable).
    fn skills(root: &std::path::Path) -> miso_core::skills::SkillCatalog {
        miso_ui_store::test_support::skill_catalog(
            root,
            &[
                ("review", "argument-hint: <path>\n"),
                ("help", ""),
                ("hidden", "user-invocable: false\n"),
            ],
        )
    }

    #[test]
    fn invocable_skills_follow_the_built_ins_with_their_hint_and_a_hidden_one_is_left_out() {
        let root = tempfile::tempdir().unwrap();

        let catalog = command_catalog(&skills(root.path()));

        let builtins = miso_core::command::registry::commands().len();
        assert_eq!(catalog.builtins.len(), builtins);
        let rows = &catalog.items[builtins..];
        let labels: Vec<_> = rows.iter().map(|item| item.label.as_str()).collect();
        assert!(labels.contains(&"/skill:help"), "{labels:?}");
        let review = rows
            .iter()
            .find(|item| item.label.starts_with("/review"))
            .unwrap();
        assert_eq!(review.label, "/review <path>");
        assert_eq!(review.description, "Review code");
        assert!(
            !labels.iter().any(|label| label.contains("hidden")),
            "{labels:?}"
        );
    }

    #[test]
    fn restart_is_listed_as_a_built_in_on_the_daemon_build_only() {
        let root = tempfile::tempdir().unwrap();

        let catalog = command_catalog(&skills(root.path()));

        assert!(
            catalog.builtins.contains("restart"),
            "{:?}",
            catalog.builtins
        );
    }

    #[test]
    fn a_configured_profile_lists_only_its_active_model_labelled_by_model_name() {
        let items = model_picker_items(&provider_id("cf"), &test_table(), &test_names(), "llama-1");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, "cf/llama-1");
        assert_eq!(items[0].label, "llama-1");
        assert!(items[0].current);
    }

    #[test]
    fn the_default_model_of_each_provider_is_one_current_catalog_entry() {
        use miso_core::config::{Config, ModelId, ProviderId};

        let openrouter = ModelId::from_legacy(
            ProviderId::new(OPENROUTER_PROVIDER).unwrap(),
            "moonshotai/kimi-k2.6",
        );
        let config = Config::default();
        let names = ModelNames::new(BTreeMap::from([
            ("openai".to_string(), vec!["gpt-6.2-sol".to_string()]),
            (
                "openrouter".to_string(),
                vec![
                    "deepseek/deepseek-v4.1-flash-1214".to_string(),
                    "moonshotai/kimi-k2.6".to_string(),
                ],
            ),
        ]));
        let providers = config.providers.clone();
        for (configured, expected) in [
            (config.model.clone(), "deepseek/deepseek-v4.1-flash-1214"),
            (openrouter, "moonshotai/kimi-k2.6"),
        ] {
            let current = picker_model_name(&configured);
            assert_eq!(current, expected);

            let catalog = model_picker_items(&configured.provider(), &providers, &names, &current);
            let marked: Vec<_> = catalog.iter().filter(|item| item.current).collect();
            assert_eq!(marked.len(), 1, "exactly one Current entry for {current}");
            assert_eq!(marked[0].label, expected);
        }

        // The OpenAI default is a real catalog entry, not an appended custom one.
        let openai_default =
            ModelId::from_legacy(ProviderId::new("openai").unwrap(), "gpt-6.2-sol");
        assert_eq!(
            model_picker_items(
                &openai_default.provider(),
                &providers,
                &names,
                &picker_model_name(&openai_default),
            )
            .len(),
            model_picker_items(&openai_default.provider(), &providers, &names, "").len(),
        );
    }
}
