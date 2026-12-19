//! The Config Prompt's value text: the names and editor text of its number fields, the parsers
//! that turn typed text into a [`Setting`], and the names of its effort and auto approval values.

use super::List;
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Effort;
use crate::config::{ConfigState, ModelId, Setting, SettingKey};
use std::num::{NonZeroU64, NonZeroUsize};

pub(super) fn number_name(key: SettingKey) -> String {
    match key {
        SettingKey::MaxConcurrentAgents => "max agents".to_owned(),
        SettingKey::GitTimeout => "git timeout".to_owned(),
        SettingKey::ToolLimit(limit) => limit.as_str().to_owned(),
        other => other.to_string(),
    }
}

pub(super) fn number_text(config: &ConfigState, key: SettingKey) -> String {
    let saved = &config.saved;
    match key {
        SettingKey::MaxConcurrentAgents => saved.max_concurrent_agents.to_string(),
        SettingKey::GitTimeout => saved.file_reference_git_timeout_ms.to_string(),
        SettingKey::ToolLimit(limit) => saved.tool_limits.get(limit).to_string(),
        _ => String::new(),
    }
}

pub(super) fn parse_number(key: SettingKey, text: &str) -> Result<Setting, String> {
    let text = text.trim();
    let above_zero = || "Enter a whole number above 0.".to_owned();
    match key {
        SettingKey::MaxConcurrentAgents => text
            .parse::<NonZeroUsize>()
            .map(Setting::MaxConcurrentAgents)
            .map_err(|_| above_zero()),
        SettingKey::GitTimeout => text
            .parse::<NonZeroU64>()
            .map(Setting::GitTimeout)
            .map_err(|_| above_zero()),
        SettingKey::ToolLimit(limit) => text
            .parse::<NonZeroUsize>()
            .map(|value| Setting::ToolLimit(limit, value))
            .map_err(|_| above_zero()),
        _ => Err(above_zero()),
    }
}

pub(super) fn parse_item(list: List, text: &str) -> Result<String, String> {
    let text = text.trim();
    match list {
        List::ShellRules => PermissionRule::try_from(text.to_owned())
            .map(|rule| rule.to_string())
            .map_err(|error| format!("Not a shell rule: {error}.")),
        List::ReadRoots if text.is_empty() => Err("Enter a path.".to_owned()),
        List::ReadRoots => Ok(text.to_owned()),
    }
}

pub(super) fn parse_decision_model(text: &str) -> Result<Setting, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Setting::DecisionModel(None));
    }
    trimmed
        .parse::<ModelId>()
        .map(|id| Setting::DecisionModel(Some(id)))
        .map_err(|err| err.to_string())
}

pub(super) fn effort_name(effort: Option<Effort>) -> &'static str {
    effort.map_or("default", Effort::as_str)
}

pub(super) fn auto_approval_name(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}
