use crate::config::{ModelId, ProviderKind, models_for_provider};
use crate::ui::realm::slash::picker::PickerItem;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeCatalogEntry {
    pub id: String,
    pub label: String,
}

impl ModeCatalogEntry {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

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

/// The Model Picker rows for `provider`. A row's value is the full Model ID, so a pick is parsed
/// back with `FromStr`; its label is the model as the picker shows it. `active_model` is the
/// current model as the picker spells it, added when it is not one of the provider's models.
/// The model as the picker catalog spells it: OpenAI entries carry their `openai/` prefix,
/// OpenRouter entries are the model as typed.
pub fn picker_model_name(model: &ModelId) -> String {
    match model.provider() {
        ProviderKind::OpenAi => model.to_string(),
        ProviderKind::OpenRouter => model.model().to_string(),
    }
}

pub fn model_catalog(provider: &str, active_model: &str) -> Vec<PickerItem> {
    let mut models = models_for_provider(provider)
        .iter()
        .map(|model| (model.to_string(), picker_model_name(model)))
        .collect::<Vec<_>>();

    if !active_model.trim().is_empty() && !models.iter().any(|(_, label)| label == active_model) {
        let value = match ProviderKind::parse(provider) {
            Ok(kind) => ModelId::from_legacy(kind, active_model).to_string(),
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
    fn openai_profiles_include_gpt_6_1_sol() {
        for provider in [OPENAI_OAUTH_PROVIDER, OPENAI_API_KEY_PROVIDER] {
            let models = model_catalog(provider, "openai/gpt-6.1-sol");
            assert!(models.iter().any(|item| item.value == "openai/gpt-6.1-sol"));
        }
    }

    #[test]
    fn openrouter_includes_kimi_k3() {
        let models = model_catalog(OPENROUTER_PROVIDER, "moonshotai/kimi-k3");
        assert!(models.iter().any(|item| {
            item.value == "openrouter/moonshotai/kimi-k3" && item.label == "moonshotai/kimi-k3"
        }));
    }

    #[test]
    fn current_model_is_included_when_missing_from_defaults() {
        let models = model_catalog(OPENAI_OAUTH_PROVIDER, "custom/model");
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
}
