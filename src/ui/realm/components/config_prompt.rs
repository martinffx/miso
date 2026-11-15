//! The Config Prompt: `/config` as four tabs of the shared [`PromptPanel`], each a form over
//! `miso.toml`.
//!
//! A tab shows one option row per field as `field: value`. Enter on a list field swaps the form
//! for its values, Enter on a number field or a `+ Add` row opens the inline editor, and Esc goes
//! back one step; Esc on a form closes the prompt. A choice sends `Command::SetSetting` and
//! returns to the form; the prompt reads the saved config back from the Agent Store, so a row
//! shows the new value once the Agent has published it.

use std::collections::HashMap;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;

use super::prompt::{
    BodyLine, Clock, PanelOutcome, PromptEvent, PromptOption, PromptPanel, PromptTab, TabState,
    prompt_msg,
};
use crate::agent::protocol::{Command, ProviderEntry};
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Effort;
use crate::auth::CredentialStatus;
use crate::config::{
    ConfigState, ModelId, ProviderKind, Setting, SettingKey, ToolLimit, models_for_provider,
};
use crate::ui::realm::slash::{ModeCatalogEntry, theme_catalog};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::{AgentStore, Shared};
use crate::ui::theme::UiTheme;
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

/// The most agents the editor accepts.
const MAX_CONCURRENT_AGENTS: usize = 64;
const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];
const RESTART: &str = "Applies on restart.";
const FOOTER: &str = "←/→ tab · Enter edit · Esc back";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TabKey {
    General,
    Model,
    Permissions,
    Tools,
}

const TABS: [TabKey; 4] = [
    TabKey::General,
    TabKey::Model,
    TabKey::Permissions,
    TabKey::Tools,
];

impl TabKey {
    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Model => "Model",
            Self::Permissions => "Permissions",
            Self::Tools => "Tools",
        }
    }

    /// The tab that shows `key`.
    fn of(key: SettingKey) -> Self {
        match key {
            SettingKey::Theme
            | SettingKey::LogLevel
            | SettingKey::MaxConcurrentAgents
            | SettingKey::GitTimeout => Self::General,
            SettingKey::Model | SettingKey::Mode | SettingKey::ReasoningEffort => Self::Model,
            SettingKey::ShellRules | SettingKey::ReadRoots => Self::Permissions,
            SettingKey::ToolLimit(_) => Self::Tools,
        }
    }
}

/// A list saved whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    ShellRules,
    ReadRoots,
}

impl List {
    fn name(self) -> &'static str {
        match self {
            Self::ShellRules => "shell rule",
            Self::ReadRoots => "read root",
        }
    }

    fn items(self, config: &ConfigState) -> &[String] {
        match self {
            Self::ShellRules => &config.saved.shell_rules,
            Self::ReadRoots => &config.saved.read_roots,
        }
    }

    fn setting(self, items: Vec<String>) -> Setting {
        match self {
            Self::ShellRules => Setting::ShellRules(items),
            Self::ReadRoots => Setting::ReadRoots(items),
        }
    }
}

/// What an option row of a form stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Setting(SettingKey),
    /// The provider half of the model; it locks with [`SettingKey::Model`].
    Provider,
    Item(List, usize),
    Add(List),
}

/// What choosing a value does.
#[derive(Debug, Clone, PartialEq)]
enum Action {
    Save(Setting),
    ShowModels(ProviderKind),
    Remove(List, usize),
}

#[derive(Debug, Clone, PartialEq)]
struct Choice {
    label: String,
    description: Option<String>,
    action: Action,
}

/// A list of values shown in place of a form.
#[derive(Debug, Clone, PartialEq)]
struct Values {
    /// The muted line naming what is chosen.
    title: String,
    choices: Vec<Choice>,
    highlight: usize,
    /// The form row to return to.
    back: usize,
}

/// What the inline editor edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Number(SettingKey),
    Add(List),
}

/// What a tab shows.
#[derive(Debug, Clone, PartialEq)]
enum View {
    Form,
    Values(Values),
    /// The editor is open on the highlighted form row.
    Editing(Edit),
}

pub(crate) struct ConfigPrompt {
    panel: PromptPanel<TabKey>,
    agent: Shared<AgentStore>,
    providers: Vec<ProviderEntry>,
    modes: Vec<ModeCatalogEntry>,
    config: Option<Arc<ConfigState>>,
    views: HashMap<TabKey, View>,
    /// The field behind each option row of each form, parallel to its options.
    fields: HashMap<TabKey, Vec<Field>>,
}

impl ConfigPrompt {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        providers: Vec<ProviderEntry>,
        modes: Vec<ModeCatalogEntry>,
        theme: UiTheme,
        clock: Clock,
    ) -> Self {
        let mut panel = PromptPanel::new(theme, clock)
            .without_dwell()
            .staying_on_commit();
        panel.set_footer(FOOTER);
        let mut prompt = Self {
            panel,
            agent,
            providers,
            modes,
            config: None,
            views: HashMap::new(),
            fields: HashMap::new(),
        };
        prompt.config = prompt.published_config();
        prompt.refresh();
        prompt
    }

    pub(crate) fn set_providers(&mut self, providers: Vec<ProviderEntry>) {
        self.providers = providers;
        self.refresh();
    }

    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.panel.set_theme(theme);
    }

    fn published_config(&self) -> Option<Arc<ConfigState>> {
        self.agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
    }

    /// Follows the published config: the tabs are rebuilt only when its slice moved.
    pub(crate) fn sync(&mut self) {
        let config = self.published_config();
        let same = match (&self.config, &config) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.config = config;
            self.refresh();
        }
    }

    fn view_of(&self, tab: TabKey) -> &View {
        self.views.get(&tab).unwrap_or(&View::Form)
    }

    fn refresh(&mut self) {
        let mut tabs = Vec::new();
        self.fields.clear();
        for key in TABS {
            let tab = match self.config.clone() {
                None => tab(
                    key,
                    vec![BodyLine::muted("Settings are not loaded yet.")],
                    Vec::new(),
                ),
                Some(config) => match self.view_of(key).clone() {
                    View::Values(values) => tab(
                        key,
                        vec![BodyLine::muted(values.title)],
                        values
                            .choices
                            .into_iter()
                            .map(|choice| PromptOption {
                                label: choice.label,
                                description: choice.description,
                            })
                            .collect(),
                    ),
                    View::Form | View::Editing(_) => {
                        let (rows, body) = self.form(key, &config);
                        let (fields, options): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
                        self.fields.insert(key, fields);
                        let mut tab = tab(key, body, options);
                        tab.banner = banner(key, &config);
                        tab
                    }
                },
            };
            tabs.push(tab);
        }
        self.panel.set_tabs("Config", tabs);
    }

    /// The form rows of `key` and its body.
    fn form(
        &self,
        key: TabKey,
        config: &ConfigState,
    ) -> (Vec<(Field, PromptOption)>, Vec<BodyLine>) {
        let saved = &config.saved;
        let setting = |key: SettingKey, name: &str, value: String, note: Option<&str>| {
            let option = row(config, key, name, &value, note);
            (Field::Setting(key), option)
        };
        match key {
            TabKey::General => {
                let theme = if saved.theme.is_empty() {
                    "default"
                } else {
                    &saved.theme
                };
                (
                    vec![
                        setting(SettingKey::Theme, "theme", theme.to_owned(), None),
                        setting(
                            SettingKey::MaxConcurrentAgents,
                            "max agents",
                            saved.max_concurrent_agents.to_string(),
                            Some(RESTART),
                        ),
                        setting(
                            SettingKey::LogLevel,
                            "log level",
                            saved.log_level.clone(),
                            Some(RESTART),
                        ),
                        setting(
                            SettingKey::GitTimeout,
                            "git timeout",
                            format!("{} ms", saved.file_reference_git_timeout_ms),
                            Some(
                                "How long an @path waits for git before reading the file as is. Applies on restart.",
                            ),
                        ),
                    ],
                    Vec::new(),
                )
            }
            TabKey::Model => {
                let provider = row(
                    config,
                    SettingKey::Model,
                    "provider",
                    saved.model.provider().as_str(),
                    None,
                );
                (
                    vec![
                        (Field::Provider, provider),
                        setting(
                            SettingKey::Model,
                            "model",
                            saved.model.model().to_owned(),
                            None,
                        ),
                        setting(
                            SettingKey::ReasoningEffort,
                            "effort",
                            effort_name(saved.reasoning_effort).to_owned(),
                            None,
                        ),
                        setting(SettingKey::Mode, "mode", saved.mode.clone(), None),
                    ],
                    Vec::new(),
                )
            }
            TabKey::Permissions => {
                let mut rows = Vec::new();
                for (list, name, rule_note) in [
                    (List::ShellRules, "shell", Some("Runs without asking.")),
                    (List::ReadRoots, "read root", None),
                ] {
                    for (at, item) in list.items(config).iter().enumerate() {
                        rows.push((
                            Field::Item(list, at),
                            PromptOption {
                                label: format!("{name}: {item}"),
                                description: rule_note.filter(|_| at == 0).map(str::to_owned),
                            },
                        ));
                    }
                    rows.push((
                        Field::Add(list),
                        PromptOption {
                            label: format!("+ Add a {}…", list.name()),
                            description: None,
                        },
                    ));
                }
                (
                    rows,
                    vec![BodyLine::muted(format!(
                        "Rules saved in miso.toml. Session rules live in /permissions. {RESTART}"
                    ))],
                )
            }
            TabKey::Tools => (
                ToolLimit::ALL
                    .into_iter()
                    .map(|limit| {
                        let value = saved.tool_limits.get(limit);
                        (
                            Field::Setting(SettingKey::ToolLimit(limit)),
                            PromptOption {
                                label: format!("{} · {}: {value}", limit.group(), limit.as_str()),
                                description: None,
                            },
                        )
                    })
                    .collect(),
                Vec::new(),
            ),
        }
    }

    // --- values -----------------------------------------------------------------------------

    fn values_for(&self, field: Field, back: usize, config: &ConfigState) -> Option<Values> {
        let saved = &config.saved;
        let save = |label: String, setting: Setting, description: Option<String>| Choice {
            label,
            description,
            action: Action::Save(setting),
        };
        let (title, choices, current): (String, Vec<Choice>, String) = match field {
            Field::Setting(SettingKey::Theme) => (
                "theme".into(),
                theme_catalog("")
                    .into_iter()
                    .map(|item| save(item.value.clone(), Setting::Theme(item.value), None))
                    .collect(),
                if saved.theme.is_empty() {
                    "default".into()
                } else {
                    saved.theme.clone()
                },
            ),
            Field::Setting(SettingKey::Mode) => (
                "mode".into(),
                self.modes
                    .iter()
                    .map(|mode| save(mode.id.clone(), Setting::Mode(mode.id.clone()), None))
                    .collect(),
                saved.mode.clone(),
            ),
            Field::Setting(SettingKey::ReasoningEffort) => (
                "effort".into(),
                std::iter::once(None)
                    .chain(Effort::ALL.into_iter().map(Some))
                    .map(|effort| {
                        save(
                            effort_name(effort).to_owned(),
                            Setting::ReasoningEffort(effort),
                            None,
                        )
                    })
                    .collect(),
                effort_name(saved.reasoning_effort).to_owned(),
            ),
            Field::Setting(SettingKey::LogLevel) => (
                "log level".into(),
                LOG_LEVELS
                    .iter()
                    .map(|name| save((*name).into(), Setting::LogLevel((*name).into()), None))
                    .collect(),
                saved.log_level.clone(),
            ),
            Field::Setting(SettingKey::Model) => {
                return Some(models_values(saved.model.provider(), &saved.model, back));
            }
            Field::Provider => (
                "provider".into(),
                ProviderKind::ALL
                    .iter()
                    .map(|kind| Choice {
                        label: kind.as_str().to_owned(),
                        description: self.provider_description(*kind, saved.model.provider()),
                        action: Action::ShowModels(*kind),
                    })
                    .collect(),
                saved.model.provider().as_str().to_owned(),
            ),
            Field::Item(list, at) => {
                let item = list.items(config).get(at)?;
                (
                    format!("{}: {item}", list.name()),
                    vec![Choice {
                        label: "Remove".into(),
                        description: None,
                        action: Action::Remove(list, at),
                    }],
                    String::new(),
                )
            }
            _ => return None,
        };
        let highlight = choices
            .iter()
            .position(|choice| choice.label == current)
            .unwrap_or(0);
        Some(Values {
            title,
            choices,
            highlight,
            back,
        })
    }

    fn provider_description(&self, kind: ProviderKind, current: ProviderKind) -> Option<String> {
        let status = self
            .providers
            .iter()
            .find(|entry| entry.provider == kind)
            .map(|entry| match &entry.status {
                CredentialStatus::Available => "signed in".to_owned(),
                CredentialStatus::Missing { hint } => format!("Missing: {hint}"),
            });
        match (kind == current, status) {
            (true, Some(status)) => Some(format!("Current · {status}")),
            (true, None) => Some("Current".to_owned()),
            (false, status) => status,
        }
    }

    // --- keys -------------------------------------------------------------------------------

    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> Option<PromptEvent> {
        self.sync();
        // A typed key clears the error hung under the editor.
        if let Some(tab) = self.panel.selected()
            && matches!(self.view_of(tab), View::Editing(_))
            && key.code != Key::Enter
        {
            self.panel.set_editor(self.editor_label(tab), None);
        }
        let outcome = self.panel.on_key(key);
        // The panel closes its editor on Esc without telling us.
        if let Some(tab) = self.panel.selected()
            && matches!(self.view_of(tab), View::Editing(_))
            && !self.panel.is_editing()
        {
            self.views.remove(&tab);
            self.panel.close_editor();
        }
        match outcome? {
            PanelOutcome::Commit { key, option, note } => self.commit(key, option, &note),
            PanelOutcome::Interrupt => self.back(),
        }
    }

    fn editor_label(&self, tab: TabKey) -> Option<String> {
        match self.view_of(tab) {
            View::Editing(Edit::Number(key)) => Some(number_name(*key)),
            View::Editing(Edit::Add(list)) => Some(list.name().to_owned()),
            _ => None,
        }
    }

    /// Esc: one step back, or close from a form.
    fn back(&mut self) -> Option<PromptEvent> {
        let tab = self.panel.selected()?;
        match self.views.remove(&tab) {
            None | Some(View::Form) => Some(PromptEvent::Msg(UiMsg::ConfigClose)),
            Some(View::Values(values)) => {
                self.refresh();
                self.panel.set_draft(tab, values.back, String::new());
                None
            }
            Some(View::Editing(_)) => {
                self.panel.close_editor();
                None
            }
        }
    }

    fn commit(&mut self, tab: TabKey, option: usize, note: &str) -> Option<PromptEvent> {
        let config = self.config.clone()?;
        match self.view_of(tab).clone() {
            View::Form => self.commit_form(tab, option, &config),
            View::Values(values) => self.commit_value(tab, &values, option, &config),
            View::Editing(edit) => self.commit_edit(tab, edit, option, note, &config),
        }
    }

    fn commit_form(
        &mut self,
        tab: TabKey,
        option: usize,
        config: &ConfigState,
    ) -> Option<PromptEvent> {
        let field = *self.fields.get(&tab)?.get(option)?;
        let locked = match field {
            Field::Setting(key) => config.env_locks.contains_key(&key),
            Field::Provider => config.env_locks.contains_key(&SettingKey::Model),
            Field::Item(..) | Field::Add(_) => false,
        };
        if locked {
            return None;
        }
        let edit = match field {
            Field::Setting(
                key @ (SettingKey::MaxConcurrentAgents
                | SettingKey::GitTimeout
                | SettingKey::ToolLimit(_)),
            ) => Some((Edit::Number(key), number_text(config, key))),
            Field::Add(list) => Some((Edit::Add(list), String::new())),
            _ => None,
        };
        if let Some((edit, text)) = edit {
            self.views.insert(tab, View::Editing(edit));
            self.panel.set_editor(self.editor_label(tab), None);
            self.panel.open_editor(tab, option, text);
            return None;
        }
        let values = self.values_for(field, option, config)?;
        self.show_values(tab, values);
        None
    }

    fn show_values(&mut self, tab: TabKey, values: Values) {
        let highlight = values.highlight;
        self.views.insert(tab, View::Values(values));
        self.refresh();
        self.panel.set_draft(tab, highlight, String::new());
    }

    fn commit_value(
        &mut self,
        tab: TabKey,
        values: &Values,
        option: usize,
        config: &ConfigState,
    ) -> Option<PromptEvent> {
        let choice = values.choices.get(option)?;
        let setting = match &choice.action {
            Action::ShowModels(provider) => {
                let models = models_values(*provider, &config.saved.model, values.back);
                self.show_values(tab, models);
                return None;
            }
            Action::Save(setting) => setting.clone(),
            Action::Remove(list, at) => {
                let mut items = list.items(config).to_vec();
                if *at < items.len() {
                    items.remove(*at);
                }
                list.setting(items)
            }
        };
        self.return_to_form(tab, values.back);
        self.save(setting)
    }

    fn commit_edit(
        &mut self,
        tab: TabKey,
        edit: Edit,
        option: usize,
        text: &str,
        config: &ConfigState,
    ) -> Option<PromptEvent> {
        let parsed = match edit {
            Edit::Number(key) => parse_number(key, text),
            Edit::Add(list) => parse_item(list, text).map(|item| {
                let mut items = list.items(config).to_vec();
                items.push(item);
                list.setting(items)
            }),
        };
        match parsed {
            Ok(setting) => {
                self.return_to_form(tab, option);
                self.save(setting)
            }
            Err(message) => {
                self.panel.set_editor(self.editor_label(tab), Some(message));
                None
            }
        }
    }

    fn return_to_form(&mut self, tab: TabKey, highlight: usize) {
        self.views.remove(&tab);
        self.panel.close_editor();
        self.refresh();
        self.panel.set_draft(tab, highlight, String::new());
    }

    /// Sends the setting to the Agent. A theme also asks the Model to show it at once.
    fn save(&mut self, setting: Setting) -> Option<PromptEvent> {
        let theme = match &setting {
            Setting::Theme(name) => Some(name.clone()),
            _ => None,
        };
        self.agent
            .borrow_mut()
            .dispatch(Command::SetSetting(setting));
        theme.map(|name| PromptEvent::Msg(UiMsg::ApplyTheme(name)))
    }

    pub(crate) fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
    }

    pub(crate) fn desired_height(&self, width: u16) -> u16 {
        self.panel.desired_height(width)
    }
}

fn tab(key: TabKey, body: Vec<BodyLine>, options: Vec<PromptOption>) -> PromptTab<TabKey> {
    PromptTab {
        key,
        label: key.label().to_owned(),
        banner: None,
        body,
        required_lines: 0,
        options,
        state: TabState::Open,
    }
}

/// One form row `name: value`; a locked one says which variable sets it.
fn row(
    config: &ConfigState,
    key: SettingKey,
    name: &str,
    value: &str,
    note: Option<&str>,
) -> PromptOption {
    PromptOption {
        label: format!("{name}: {value}"),
        description: match config.env_locks.get(&key) {
            Some(lock) => Some(format!("set by {}", lock.var)),
            None => note.map(str::to_owned),
        },
    }
}

/// The line pinned under the tab strip: a failed save of this tab's key, else the first env lock.
fn banner(tab: TabKey, config: &ConfigState) -> Option<String> {
    if let Some(failed) = &config.save_error
        && TabKey::of(failed.0) == tab
    {
        return Some(format!("Not saved: {}", failed.1));
    }
    config
        .env_locks
        .iter()
        .find(|(key, _)| TabKey::of(**key) == tab)
        .map(|(_, lock)| format!("Set by {} = {}", lock.var, lock.value))
}

fn models_values(provider: ProviderKind, current: &ModelId, back: usize) -> Values {
    let choices: Vec<Choice> = models_for_provider(provider.as_str())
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

fn effort_name(effort: Option<Effort>) -> &'static str {
    effort.map_or("default", Effort::as_str)
}

fn number_name(key: SettingKey) -> String {
    match key {
        SettingKey::MaxConcurrentAgents => "max agents".to_owned(),
        SettingKey::GitTimeout => "git timeout".to_owned(),
        SettingKey::ToolLimit(limit) => limit.as_str().to_owned(),
        other => other.to_string(),
    }
}

fn number_text(config: &ConfigState, key: SettingKey) -> String {
    let saved = &config.saved;
    match key {
        SettingKey::MaxConcurrentAgents => saved.max_concurrent_agents.to_string(),
        SettingKey::GitTimeout => saved.file_reference_git_timeout_ms.to_string(),
        SettingKey::ToolLimit(limit) => saved.tool_limits.get(limit).to_string(),
        _ => String::new(),
    }
}

fn parse_number(key: SettingKey, text: &str) -> Result<Setting, String> {
    let text = text.trim();
    let above_zero = || "Enter a whole number above 0.".to_owned();
    match key {
        SettingKey::MaxConcurrentAgents => text
            .parse::<NonZeroUsize>()
            .ok()
            .filter(|count| count.get() <= MAX_CONCURRENT_AGENTS)
            .map(Setting::MaxConcurrentAgents)
            .ok_or_else(|| format!("Enter a whole number from 1 to {MAX_CONCURRENT_AGENTS}.")),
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

fn parse_item(list: List, text: &str) -> Result<String, String> {
    let text = text.trim();
    match list {
        List::ShellRules => PermissionRule::try_from(text.to_owned())
            .map(|rule| rule.to_string())
            .map_err(|error| format!("Not a shell rule: {error}.")),
        List::ReadRoots if text.is_empty() => Err("Enter a path.".to_owned()),
        List::ReadRoots => Ok(text.to_owned()),
    }
}

/// The mounted component: the prompt on screen. It draws itself and takes its own keys, and
/// hands the Model a message for each; the Model reads the height back through the shared handle.
pub(crate) struct ConfigMount(pub(crate) Shared<ConfigPrompt>);

impl Component for ConfigMount {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.0.borrow_mut().view(frame, area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for ConfigMount {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        prompt_msg(key, |key| self.0.borrow_mut().on_key(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::CredentialStatus;
    use crate::config::EnvLock;
    use crate::ui::realm::components::prompt::{system_clock, test_support};
    use crate::ui::store::test_support::LiveFixture;
    use crate::ui::theme::default_theme;
    use std::collections::BTreeMap;
    use std::path::Path;
    use tokio::sync::mpsc::UnboundedReceiver;
    use tuirealm::event::KeyModifiers;

    struct Rig {
        _fixture: LiveFixture,
        prompt: ConfigPrompt,
        rx: UnboundedReceiver<Command>,
    }

    fn state(mutate: impl FnOnce(&mut ConfigState)) -> ConfigState {
        let mut state = ConfigState::for_test(BTreeMap::new(), Path::new("/cfg/miso.toml"));
        mutate(&mut state);
        state
    }

    fn saved(state: &mut ConfigState, mutate: impl FnOnce(&mut crate::config::SavedDefaults)) {
        let mut saved = (*state.saved).clone();
        mutate(&mut saved);
        state.saved = Arc::new(saved);
    }

    fn providers() -> Vec<ProviderEntry> {
        vec![
            ProviderEntry {
                provider: ProviderKind::OpenAi,
                status: CredentialStatus::Available,
                current: true,
            },
            ProviderEntry {
                provider: ProviderKind::OpenRouter,
                status: CredentialStatus::Missing {
                    hint: "set OPENROUTER_API_KEY".into(),
                },
                current: false,
            },
        ]
    }

    fn rig(config: Option<ConfigState>) -> Rig {
        let mut fixture = LiveFixture::new();
        if let Some(config) = config {
            fixture
                .live
                .update(|session| session.live_mut().set_config(Arc::new(config)));
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        let mut rig = Rig {
            prompt: ConfigPrompt::new(
                Shared::new(store),
                providers(),
                vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                default_theme(),
                system_clock(),
            ),
            _fixture: fixture,
            rx,
        };
        rig.draw();
        rig
    }

    impl Rig {
        fn draw(&mut self) -> Vec<String> {
            test_support::rows(80, 40, |frame| self.prompt.view(frame, frame.area()))
        }

        /// A key, then a frame so the panel is armed for the next Enter.
        fn tap(&mut self, code: Key) -> Option<PromptEvent> {
            let event = self.prompt.on_key(&KeyEvent {
                code,
                modifiers: KeyModifiers::NONE,
            });
            self.draw();
            event
        }

        fn type_text(&mut self, text: &str) {
            for ch in text.chars() {
                self.tap(Key::Char(ch));
            }
        }

        fn sent(&mut self) -> Vec<Setting> {
            let mut sent = Vec::new();
            while let Ok(command) = self.rx.try_recv() {
                match command {
                    Command::SetSetting(setting) => sent.push(setting),
                    other => panic!("unexpected {other:?}"),
                }
            }
            sent
        }
    }

    fn shows(screen: &[String], text: &str) -> bool {
        test_support::shows(screen, text)
    }

    fn go_to(rig: &mut Rig, tab: usize) {
        for _ in 0..tab {
            rig.tap(Key::Right);
        }
    }

    fn down(rig: &mut Rig, times: usize) {
        for _ in 0..times {
            rig.tap(Key::Down);
        }
    }

    #[test]
    fn opens_on_general_with_its_fields() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.theme = "catppuccin".into())
        })));
        let screen = rig.draw();
        for text in [
            "Config",
            "General",
            "Model",
            "Permissions",
            "Tools",
            "theme: catppuccin",
            "max agents: 4",
            "log level: info",
            "git timeout: 2000 ms",
            "Applies on restart.",
            "←/→ tab · Enter edit · Esc back",
        ] {
            assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
        }
    }

    #[test]
    fn the_model_tab_lists_provider_model_effort_and_mode() {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 1);
        let screen = rig.draw();
        for text in [
            "provider: openai",
            "model: gpt-",
            "effort: default",
            "mode: code",
        ] {
            assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
        }
    }

    #[test]
    fn the_permissions_tab_lists_rules_roots_and_add_rows() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| {
                saved.shell_rules = vec!["git status".into(), "make lint".into()];
                saved.read_roots = vec!["~/code/shared".into()];
            })
        })));
        go_to(&mut rig, 2);
        let screen = rig.draw();
        for text in [
            "shell: git status",
            "shell: make lint",
            "+ Add a shell rule…",
            "read root: ~/code/shared",
            "+ Add a read root…",
            "Session rules live in /permissions.",
        ] {
            assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
        }
    }

    #[test]
    fn the_tools_tab_lists_every_limit_with_its_group() {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 3);
        let screen = rig.draw();
        assert!(shows(&screen, "Read · read_source_bytes: 10485760"));
        let defaults = crate::config::ToolLimits::default();
        let ConfigPrompt { fields, .. } = &rig.prompt;
        assert_eq!(fields[&TabKey::Tools].len(), ToolLimit::ALL.len());
        assert_eq!(defaults.get(ToolLimit::ALL[0]).get(), 10_485_760);
    }

    #[test]
    fn without_a_config_each_tab_says_it_is_not_loaded() {
        let mut rig = rig(None);
        let screen = rig.draw();
        assert!(shows(&screen, "Settings are not loaded yet."));
        assert_eq!(rig.tap(Key::Enter), None);
        assert_eq!(rig.sent(), vec![]);
    }

    #[test]
    fn choosing_a_theme_saves_it_and_applies_it_locally() {
        let mut rig = rig(Some(state(|_| {})));
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "dracula"), "{}", screen.join("\n"));
        assert!(!shows(&screen, "max agents"));

        down(&mut rig, 2);
        let event = rig.tap(Key::Enter);

        assert_eq!(
            event,
            Some(PromptEvent::Msg(UiMsg::ApplyTheme("dracula".into())))
        );
        assert_eq!(rig.sent(), vec![Setting::Theme("dracula".into())]);
        assert!(shows(&rig.draw(), "max agents"));
    }

    #[test]
    fn max_agents_opens_an_editor_that_rejects_zero_then_saves() {
        let mut rig = rig(Some(state(|_| {})));
        down(&mut rig, 1);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "max agents:"), "{}", screen.join("\n"));

        rig.tap(Key::Backspace);
        rig.type_text("0");
        assert_eq!(rig.tap(Key::Enter), None);
        let screen = rig.draw();
        assert!(shows(&screen, "Enter a whole number from 1 to 64."));
        assert_eq!(rig.sent(), vec![]);

        rig.tap(Key::Backspace);
        rig.type_text("8");
        assert!(!shows(&rig.draw(), "Enter a whole number"));
        assert_eq!(rig.tap(Key::Enter), None);
        assert_eq!(
            rig.sent(),
            vec![Setting::MaxConcurrentAgents(NonZeroUsize::new(8).unwrap())]
        );
        assert!(shows(&rig.draw(), "max agents: 4"));
    }

    #[test]
    fn a_number_above_the_most_agents_is_refused() {
        let mut rig = rig(Some(state(|_| {})));
        down(&mut rig, 1);
        rig.tap(Key::Enter);
        rig.tap(Key::Backspace);
        rig.type_text("65");
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "from 1 to 64"));
        assert_eq!(rig.sent(), vec![]);
    }

    #[test]
    fn provider_then_model_saves_the_pair() {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 1);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(
            shows(&screen, "Current · signed in"),
            "{}",
            screen.join("\n")
        );
        assert!(shows(&screen, "Missing: set OPENROUTER_API_KEY"));

        down(&mut rig, 1);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "openrouter models"), "{}", screen.join("\n"));
        assert!(shows(&screen, "anthropic/claude-opus-5.5"));

        down(&mut rig, 2);
        rig.tap(Key::Enter);
        let expected: ModelId = "openrouter/anthropic/claude-opus-5.5".parse().unwrap();
        assert_eq!(rig.sent(), vec![Setting::Model(expected)]);
        assert!(shows(&rig.draw(), "provider:"));
    }

    #[test]
    fn effort_default_saves_none() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.reasoning_effort = Some(Effort::High))
        })));
        go_to(&mut rig, 1);
        down(&mut rig, 2);
        rig.tap(Key::Enter);
        // `high` is highlighted; `default` is three rows up.
        for _ in 0..3 {
            rig.tap(Key::Up);
        }
        rig.tap(Key::Enter);
        assert_eq!(rig.sent(), vec![Setting::ReasoningEffort(None)]);
    }

    #[test]
    fn a_locked_row_cannot_be_opened_and_the_banner_names_the_variable() {
        let locks = BTreeMap::from([(
            SettingKey::Model,
            EnvLock {
                var: "MISO_MODEL",
                value: "openrouter/anthropic/claude-opus-5-5".into(),
            },
        )]);
        let mut rig = rig(Some(ConfigState::for_test(
            locks,
            Path::new("/cfg/miso.toml"),
        )));
        go_to(&mut rig, 1);
        let screen = rig.draw();
        assert!(shows(
            &screen,
            "Set by MISO_MODEL = openrouter/anthropic/claude-opus-5-5"
        ));
        assert!(shows(&screen, "set by MISO_MODEL"));

        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "provider: openai"), "stayed on the form");
        down(&mut rig, 1);
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "model: gpt-"));
        assert_eq!(rig.sent(), vec![]);
    }

    #[test]
    fn a_failed_save_shows_on_the_tab_that_owns_the_key() {
        let mut rig = rig(Some(state(|state| {
            state.save_error = Some(Arc::new((
                SettingKey::Theme,
                "Failed to write config file: Permission denied".into(),
            )));
        })));
        let screen = rig.draw();
        assert!(shows(
            &screen,
            "Not saved: Failed to write config file: Permission denied"
        ));
        go_to(&mut rig, 1);
        assert!(!shows(&rig.draw(), "Not saved"));
    }

    #[test]
    fn adding_a_shell_rule_validates_then_saves_the_whole_list() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.shell_rules = vec!["git status".into()])
        })));
        go_to(&mut rig, 2);
        down(&mut rig, 1);
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "shell rule:"));

        rig.type_text("ls * -l");
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "Not a shell rule"));
        assert_eq!(rig.sent(), vec![]);

        for _ in 0..7 {
            rig.tap(Key::Backspace);
        }
        rig.type_text("cargo test *");
        rig.tap(Key::Enter);

        assert_eq!(
            rig.sent(),
            vec![Setting::ShellRules(vec![
                "git status".into(),
                "cargo test *".into()
            ])]
        );
    }

    #[test]
    fn removing_a_shell_rule_saves_the_list_without_it() {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| {
                saved.shell_rules = vec!["git status".into(), "make lint".into()]
            })
        })));
        go_to(&mut rig, 2);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "Remove"), "{}", screen.join("\n"));
        assert!(shows(&screen, "shell rule: git status"));

        rig.tap(Key::Enter);
        assert_eq!(
            rig.sent(),
            vec![Setting::ShellRules(vec!["make lint".into()])]
        );
    }

    #[test]
    fn a_blank_read_root_is_refused() {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 2);
        down(&mut rig, 2);
        rig.tap(Key::Enter);
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "Enter a path."));
        assert_eq!(rig.sent(), vec![]);
    }

    #[test]
    fn a_tool_limit_is_edited_and_saved() {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 3);
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "read_source_bytes:"));
        for _ in 0..8 {
            rig.tap(Key::Backspace);
        }
        rig.type_text("0");
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "Enter a whole number above 0."));
        rig.tap(Key::Backspace);
        rig.type_text("5000");
        rig.tap(Key::Enter);
        assert_eq!(
            rig.sent(),
            vec![Setting::ToolLimit(
                ToolLimit::ReadSourceBytes,
                NonZeroUsize::new(5000).unwrap()
            )]
        );
    }

    #[test]
    fn escape_steps_back_then_closes() {
        let mut rig = rig(Some(state(|_| {})));
        rig.tap(Key::Enter);
        assert!(!shows(&rig.draw(), "max agents"));

        assert_eq!(rig.tap(Key::Esc), None);
        assert!(shows(&rig.draw(), "max agents"));
        assert_eq!(rig.sent(), vec![]);

        // The editor closes on its own Esc and leaves the form.
        down(&mut rig, 1);
        rig.tap(Key::Enter);
        assert_eq!(rig.tap(Key::Esc), None);
        assert!(shows(&rig.draw(), "max agents: 4"));

        assert_eq!(
            rig.tap(Key::Esc),
            Some(PromptEvent::Msg(UiMsg::ConfigClose))
        );
    }

    #[test]
    fn new_providers_replace_the_status_shown() {
        let mut rig = rig(Some(state(|_| {})));
        rig.prompt.set_providers(vec![]);
        go_to(&mut rig, 1);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "Current"));
        assert!(!shows(&screen, "signed in"));
    }
}
