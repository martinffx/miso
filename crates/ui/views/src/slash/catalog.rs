use crate::slash::picker::PickerItem;
use miso_core::config::{
    LEGACY_OPENAI_PROVIDER, ModelId, ModelNames, ProviderId, ProviderKind, ProviderTable,
};

use miso_core::credentials::Readiness;
use miso_core::protocol::ProviderStatus;
use std::collections::BTreeMap;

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

/// The Model Picker rows, each the full Model ID as both label and value: `current` first, then
/// the `recents` that are listed, then the rest alphabetically. Every Provider Profile whose
/// status is not blocked is listed, and the current one unless it is, even when there are no
/// statuses; `current` always has a row.
pub(crate) fn model_picker_items(
    capabilities: Option<&miso_core::types::RuntimeCapabilities>,
    statuses: &[ProviderStatus],
    providers: &ProviderTable,
    model_names: &ModelNames,
    current: &ModelId,
    recents: &[ModelId],
) -> Vec<PickerItem> {
    let blocked = |status: &ProviderStatus| {
        matches!(
            status.status.readiness(status.kind.as_str()),
            Readiness::Blocked(_)
        )
    };
    let own = current.provider();
    let unreported = !statuses.iter().any(|status| status.kind == own);
    let mut listed: BTreeMap<String, ModelId> = statuses
        .iter()
        .filter(|status| !blocked(status))
        .map(|status| &status.kind)
        .chain(unreported.then_some(&own))
        .flat_map(|provider| profile_models(provider, providers, model_names))
        .map(|model| (model.to_string(), model))
        .collect();
    if let Some(caps) = capabilities {
        for name in &caps.models {
            if name.chars().any(char::is_control) {
                continue;
            }
            let Ok(model) = format!("{own}/{name}").parse::<ModelId>() else {
                continue;
            };
            if model.model() == name {
                listed.insert(model.to_string(), model);
            }
        }
    }
    listed.remove(&current.to_string());

    let mut rows = vec![(current.to_string(), "Current session model")];
    for recent in recents {
        if let Some((name, _)) = listed.remove_entry(&recent.to_string()) {
            rows.push((name, "Recently used"));
        }
    }
    rows.extend(listed.into_keys().map(|name| (name, "")));

    rows.into_iter()
        .enumerate()
        .map(|(row, (name, description))| {
            let label = miso_ui_components::text::escaped_line(&name);
            PickerItem::new(name, label, description).current(row == 0)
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

    fn names_of(models: &[ModelId]) -> Vec<String> {
        models.iter().map(ModelId::to_string).collect()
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
        assert_eq!(
            names_of(&profile_models(
                &provider_id("claude-agent"),
                &test_table(),
                &names
            )),
            [
                "claude-agent/claude-haiku-5-5",
                "claude-agent/claude-opus-5-5"
            ]
        );
    }

    #[test]
    fn built_ins_list_every_models_dev_model_alphabetically() {
        let (table, names) = (test_table(), test_names());
        for provider in [OPENAI_OAUTH_PROVIDER, OPENAI_API_KEY_PROVIDER] {
            assert_eq!(
                names_of(&profile_models(&provider_id(provider), &table, &names)),
                [
                    "openai/gpt-6-luna",
                    "openai/gpt-6.2-astra",
                    "openai/gpt-6.2-sol",
                ]
            );
        }
        assert_eq!(
            names_of(&profile_models(
                &provider_id(OPENROUTER_PROVIDER),
                &table,
                &names
            )),
            [
                "openrouter/anthropic/claude-fable-5.2",
                "openrouter/deepseek/deepseek-v4.1-flash-1214",
                "openrouter/moonshotai/kimi-k3",
                "openrouter/moonshotai/kimi-k3.1-pro",
            ]
        );
    }

    #[test]
    fn blank_cached_model_names_and_an_empty_cache_list_nothing() {
        let config: Config = toml::from_str(
            "provider = \"cf\"\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\n",
        )
        .unwrap();
        let blank = ModelNames::new(BTreeMap::from([(
            "dev".to_string(),
            vec!["".to_string(), "   ".to_string()],
        )]));
        for names in [blank, ModelNames::default()] {
            assert!(profile_models(&provider_id("cf"), &config.providers, &names).is_empty());
        }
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
}
