//! The Config Panel's Settings tab rows: one per setting, with its Saved Default, any Env Lock,
//! the restart marker and the last save error.
//!
//! [`SettingsProps`] is what the tab selects from the published config; [`SettingsView`] keeps
//! the built rows in a `Memo`, so they are rebuilt only when the config, the filter, the
//! selection, the theme or the width change.

use crate::agent::types::Effort;
use crate::config::{ConfigState, SettingKey};
use crate::identity::Same;
use crate::ui::component::Memo;
use crate::ui::theme::UiTheme;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::sync::Arc;

/// Every setting, in the order the tab lists them.
pub(crate) const SETTING_KEYS: [SettingKey; 6] = [
    SettingKey::Theme,
    SettingKey::Model,
    SettingKey::Mode,
    SettingKey::ReasoningEffort,
    SettingKey::LogLevel,
    SettingKey::MaxConcurrentAgents,
];

/// The settings whose name contains `filter`, ignoring case.
pub(crate) fn visible_keys(filter: &str) -> Vec<SettingKey> {
    let filter = filter.to_lowercase();
    SETTING_KEYS
        .into_iter()
        .filter(|key| key.to_string().contains(&filter))
        .collect()
}

pub(crate) fn effort_name(effort: Option<Effort>) -> &'static str {
    effort.map_or("default", Effort::as_str)
}

/// The Saved Default of `key` as text.
pub(crate) fn saved_value(config: &ConfigState, key: SettingKey) -> String {
    let saved = &config.saved;
    match key {
        SettingKey::Theme if saved.theme.is_empty() => "default".to_owned(),
        SettingKey::Theme => saved.theme.clone(),
        SettingKey::Model => saved.model.to_string(),
        SettingKey::Mode => saved.mode.clone(),
        SettingKey::ReasoningEffort => effort_name(saved.reasoning_effort).to_owned(),
        SettingKey::LogLevel => saved.log_level.clone(),
        SettingKey::MaxConcurrentAgents => saved.max_concurrent_agents.to_string(),
        // Shim: the panel does not list these keys yet.
        SettingKey::GitTimeout => saved.file_reference_git_timeout_ms.to_string(),
        SettingKey::ToolLimit(limit) => saved.tool_limits.get(limit).to_string(),
        SettingKey::ShellRules => saved.shell_rules.join(", "),
        SettingKey::ReadRoots => saved.read_roots.join(", "),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SettingsProps {
    pub config: Arc<ConfigState>,
    pub filter: String,
    pub selected: usize,
    pub theme: UiTheme,
}

impl Same for SettingsProps {
    fn same(&self, other: &Self) -> bool {
        self.config.same(&other.config)
            && self.filter == other.filter
            && self.selected == other.selected
            && self.theme == other.theme
    }
}

struct RowsKey {
    props: SettingsProps,
    width: u16,
}

impl Same for RowsKey {
    fn same(&self, other: &Self) -> bool {
        self.width == other.width && self.props.same(&other.props)
    }
}

const LABEL_WIDTH: usize = 22;

fn row(props: &SettingsProps, at: usize, key: SettingKey, width: u16) -> Line<'static> {
    let lock = props.config.env_locks.get(&key);
    let value = lock.map_or_else(
        || saved_value(&props.config, key),
        |lock| lock.value.clone(),
    );
    let mut notes = Vec::new();
    if let Some(lock) = lock {
        notes.push(format!("set by {}", lock.var));
    }
    if key.applies_on_restart() {
        notes.push("applies on restart".to_owned());
    }
    let error = props
        .config
        .save_error
        .as_ref()
        .filter(|error| error.0 == key)
        .map(|error| format!("not saved: {}", error.1));
    let selected = at == props.selected;
    let base = if lock.is_some() {
        props.theme.muted
    } else if selected {
        props.theme.accent_bold
    } else {
        Style::default()
    };
    let marker = if selected { "> " } else { "  " };
    let mut text = format!("{marker}{:<LABEL_WIDTH$}{value}", key.to_string());
    if !notes.is_empty() {
        text.push_str(&format!("  ({})", notes.join(", ")));
    }
    let mut spans = vec![Span::styled(truncate(&text, width), base)];
    if let Some(error) = error {
        spans.push(Span::styled(format!("  {error}"), props.theme.error_accent));
    }
    Line::from(spans)
}

fn truncate(text: &str, width: u16) -> String {
    text.chars().take(usize::from(width)).collect()
}

/// The rows of the tab, memoized.
pub(crate) struct SettingsView {
    rows: Memo<RowsKey, Vec<Line<'static>>>,
}

impl SettingsView {
    pub(crate) fn new() -> Self {
        Self { rows: Memo::new() }
    }

    pub(crate) fn lines(&mut self, props: SettingsProps, width: u16) -> &[Line<'static>] {
        self.rows.get(RowsKey { props, width }, |key| {
            visible_keys(&key.props.filter)
                .into_iter()
                .enumerate()
                .map(|(at, setting)| row(&key.props, at, setting, key.width))
                .collect()
        })
    }
}
