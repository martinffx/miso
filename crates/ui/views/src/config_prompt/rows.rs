//! The Config Prompt's General, provider and model rows, and the values the last two open.

use super::*;
use crate::slash::catalog::profile_models;
use miso_core::config::{ModelNames, ProviderKind, ProviderTable, SavedDefaults};
use miso_core::credentials::Readiness;

/// The rows of the General tab.
pub(super) fn general_rows(
    config: &ConfigState,
    saved: &SavedDefaults,
) -> Vec<(Field, PromptOption)> {
    let setting = |key: SettingKey, name: &str, value: &str, note: Option<&str>| {
        (Field::Setting(key), row(config, key, name, value, note))
    };
    let theme = if saved.theme.is_empty() {
        "default"
    } else {
        &saved.theme
    };
    vec![
        setting(SettingKey::Theme, "theme", theme, None),
        setting(
            SettingKey::MaxConcurrentAgents,
            "max agents",
            &saved.max_concurrent_agents.to_string(),
            Some(RESTART),
        ),
        setting(
            SettingKey::LogLevel,
            "log level",
            &saved.log_level,
            Some(RESTART),
        ),
        setting(
            SettingKey::GitTimeout,
            "git timeout",
            &format!("{} ms", saved.file_reference_git_timeout_ms),
            Some(
                "How long an @path waits for git before reading the file as is. Applies on restart.",
            ),
        ),
        setting(
            SettingKey::Fullscreen,
            "fullscreen",
            on_off_name(saved.fullscreen),
            Some("Applies the next time miso starts."),
        ),
        setting(
            SettingKey::FlushOnExit,
            "flush on exit",
            on_off_name(saved.flush_on_exit),
            Some("Applies at quit, in fullscreen."),
        ),
        setting(
            SettingKey::Verbosity,
            "verbosity",
            saved.verbosity.as_str(),
            Some(RESTART),
        ),
        setting(
            SettingKey::Cursor,
            "cursor",
            saved.cursor.shape.as_str(),
            None,
        ),
        setting(
            SettingKey::CursorBlink,
            "cursor blink",
            on_off_name(saved.cursor.blink),
            None,
        ),
    ]
}

/// The Provider Profile row of the Model tab.
pub(super) fn provider_row(config: &ConfigState, saved: &SavedDefaults) -> (Field, PromptOption) {
    (
        Field::Provider,
        row(
            config,
            SettingKey::Model,
            "provider",
            saved.model.provider().as_str(),
            None,
        ),
    )
}

/// The Model row of the Model tab.
pub(super) fn model_row(config: &ConfigState, saved: &SavedDefaults) -> (Field, PromptOption) {
    (
        Field::Setting(SettingKey::Model),
        row(
            config,
            SettingKey::Model,
            "model",
            saved.model.model(),
            None,
        ),
    )
}

/// The Provider Profile choices, with their Credential status and `current` marked.
pub(super) fn provider_values(
    saved: &SavedDefaults,
    statuses: &[ProviderStatus],
    table: &ProviderTable,
    back: usize,
) -> Values {
    let current = saved.model.provider();
    let choices: Vec<Choice> = provider_ids(statuses, table)
        .into_iter()
        .map(|provider| Choice {
            label: provider.as_str().to_owned(),
            description: provider_description(statuses, &provider, &current),
            action: Action::ShowModels(provider),
        })
        .collect();
    let highlight = choices
        .iter()
        .position(
            |choice| matches!(&choice.action, Action::ShowModels(provider) if provider == &current),
        )
        .unwrap_or(0);
    Values {
        title: "provider".into(),
        choices,
        highlight,
        back,
    }
}

/// The models `provider` lists: its mapping then its extra models, each group alphabetically,
/// with the current model appended when it is not one of them.
pub(super) fn models_values(
    provider: ProviderId,
    current: &ModelId,
    back: usize,
    table: &ProviderTable,
    model_names: &ModelNames,
) -> Values {
    let mut models = profile_models(&provider, table, model_names);
    if current.provider() == provider && !models.contains(current) {
        models.push(current.clone());
    }
    let choices: Vec<Choice> = models
        .into_iter()
        .map(|model| Choice {
            label: model.model().to_owned(),
            description: None,
            action: Action::Save(Setting::Model(model)),
        })
        .collect();
    let highlight = choices
        .iter()
        .position(|choice| {
            matches!(&choice.action, Action::Save(Setting::Model(model)) if model == current)
        })
        .unwrap_or(0);
    Values {
        title: format!("{} models", provider.as_str()),
        choices,
        highlight,
        back,
    }
}

fn provider_ids(statuses: &[ProviderStatus], table: &ProviderTable) -> Vec<ProviderId> {
    let mut ids: Vec<ProviderId> = statuses.iter().map(|entry| entry.kind.clone()).collect();
    for kind in ProviderKind::all(table) {
        let id = kind.id();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn provider_description(
    statuses: &[ProviderStatus],
    kind: &ProviderId,
    current: &ProviderId,
) -> Option<String> {
    let status = statuses
        .iter()
        .find(|entry| &entry.kind == kind)
        .map(|entry| match entry.status.readiness(kind.as_str()) {
            Readiness::Ready => "signed in".to_owned(),
            Readiness::Blocked(hint) => format!("Missing: {hint}"),
            Readiness::Unchecked(note) => note.to_owned(),
        });
    match (kind == current, status) {
        (true, Some(status)) => Some(format!("Current · {status}")),
        (true, None) => Some("Current".to_owned()),
        (false, status) => status,
    }
}
