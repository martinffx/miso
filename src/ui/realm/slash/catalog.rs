use crate::config::{LEGACY_OPENAI_PROVIDER, ModelId, ProviderId, models_for_provider};
use crate::ui::realm::slash::picker::PickerItem;

pub use crate::prompt::ModeCatalogEntry;

/// The slash picker's rows. Built-in rows are recorded as they are built, so the picker
/// decides "run or insert" from its own catalog and not by re-parsing the row text.
pub struct CommandCatalog {
    pub items: Vec<PickerItem>,
    pub builtins: std::collections::HashSet<String>,
}

pub fn command_catalog(skills: &crate::skills::SkillCatalog) -> CommandCatalog {
    let mut items: Vec<_> = crate::command::registry::commands()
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
                let name = crate::command::registry::skill_command_name(&metadata.name);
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

/// The Model Picker rows for `provider`. A row's value is the full Model ID, so a pick is parsed
/// back with `FromStr`; its label is the model as the picker shows it. `active_model` is the
/// current model as the picker spells it, added when it is not one of the provider's models.
pub fn model_picker_items(provider: &str, active_model: &str) -> Vec<PickerItem> {
    let mut models = models_for_provider(provider)
        .iter()
        .map(|model| (model.to_string(), picker_model_name(model)))
        .collect::<Vec<_>>();

    if !active_model.trim().is_empty() && !models.iter().any(|(_, label)| label == active_model) {
        let value = match ProviderId::from_spelling(provider) {
            Ok(provider) => ModelId::from_legacy(provider, active_model).to_string(),
            Err(_) => active_model.to_string(),
        };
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

pub fn theme_catalog(active_theme: &str) -> Vec<PickerItem> {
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

pub fn mode_catalog(modes: &[ModeCatalogEntry], active_mode: &str) -> Vec<PickerItem> {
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
    use crate::config::{OPENAI_API_KEY_PROVIDER, OPENAI_OAUTH_PROVIDER, OPENROUTER_PROVIDER};

    #[test]
    fn openai_profiles_include_gpt_6_2_sol() {
        for provider in [OPENAI_OAUTH_PROVIDER, OPENAI_API_KEY_PROVIDER] {
            let models = model_picker_items(provider, "openai/gpt-6.2-sol");
            assert!(models.iter().any(|item| item.value == "openai/gpt-6.2-sol"));
        }
    }

    #[test]
    fn openrouter_includes_kimi_k3() {
        let models = model_picker_items(OPENROUTER_PROVIDER, "moonshotai/kimi-k3");
        assert!(models.iter().any(|item| {
            item.value == "openrouter/moonshotai/kimi-k3" && item.label == "moonshotai/kimi-k3"
        }));
    }

    #[test]
    fn current_model_is_included_when_missing_from_defaults() {
        let models = model_picker_items(OPENAI_OAUTH_PROVIDER, "custom/model");
        assert!(
            models
                .iter()
                .any(|item| item.label == "custom/model" && item.current)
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
    fn skills(root: &std::path::Path) -> crate::skills::SkillCatalog {
        crate::ui::store::test_support::skill_catalog(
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

        let builtins = crate::command::registry::commands().len();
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
        let items = model_picker_items("cf", "llama-1");

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, "cf/llama-1");
        assert_eq!(items[0].label, "llama-1");
        assert!(items[0].current);
    }

    #[test]
    fn the_default_model_of_each_provider_is_one_current_catalog_entry() {
        use crate::config::{Config, ModelId, ProviderId};

        let openrouter = ModelId::from_legacy(
            ProviderId::new(OPENROUTER_PROVIDER).unwrap(),
            "moonshotai/kimi-k2.6",
        );
        for (configured, expected) in [
            (Config::default().model, "deepseek/deepseek-v4.1-flash-1017"),
            (openrouter, "moonshotai/kimi-k2.6"),
        ] {
            let current = picker_model_name(&configured);
            assert_eq!(current, expected);

            let catalog = model_picker_items(&configured.provider().to_string(), &current);
            let marked: Vec<_> = catalog.iter().filter(|item| item.current).collect();
            assert_eq!(marked.len(), 1, "exactly one Current entry for {current}");
            assert_eq!(marked[0].label, expected);
        }

        // The OpenAI default is a real catalog entry, not an appended custom one.
        let default = Config::default().model;
        let provider = default.provider().to_string();
        assert_eq!(
            model_picker_items(&provider, &picker_model_name(&default)).len(),
            model_picker_items(&provider, "").len(),
        );
    }
}
