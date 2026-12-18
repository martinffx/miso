//! The Config Prompt: `/config` as four tabs of the shared [`PromptPanel`], each a form over
//! `miso.toml`.
//!
//! A tab shows one option row per field as `field: value`. Enter on a list field swaps the form
//! for its values, Enter on a number field or a `+ Add` row opens the inline editor, and Esc goes
//! back one step; Esc on a form closes the prompt. A choice sends `Action::SetSetting` and
//! returns to the form; the prompt reads the saved config back from the Agent Store, so a row
//! shows the new value once the Agent has published it.

use crate::ui::realm::layout::Measure;
use std::collections::HashMap;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::Arc;

use super::prompt::{
    BodyLine, Clock, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState,
};
use crate::agent::protocol::ProviderStatus;
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Effort;
use crate::auth::Readiness;
use crate::config::{
    ConfigState, ModelId, ProviderId, ProviderTable, SandboxMode, Setting, SettingKey, ToolLimit,
    models_for_provider,
};
use crate::keymap::Keymap;
use crate::ui::realm::slash::{ModeCatalogEntry, theme_catalog};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{ActiveTheme, UiAction, active_theme, config_opening, keymap};
use crate::ui::store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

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
            SettingKey::ShellRules
            | SettingKey::ReadRoots
            | SettingKey::DecisionModel
            | SettingKey::AutoApproval
            | SettingKey::SandboxMode
            | SettingKey::ProjectTrust => Self::Permissions,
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
    ShowModels(ProviderId),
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
    DecisionModel,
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
    /// Where it learns it was opened, and with which providers.
    ui: Shared<UiStore>,
    /// How many openings from closed it has started afresh for.
    opens_seen: u64,
    providers: Vec<ProviderStatus>,
    modes: Vec<ModeCatalogEntry>,
    config: Option<Arc<ConfigState>>,
    views: HashMap<TabKey, View>,
    /// The field behind each option row of each form, parallel to its options.
    fields: HashMap<TabKey, Vec<Field>>,
}

impl ConfigPrompt {
    /// The prompt, closed: it is mounted once and starts afresh each time the UI Store opens it.
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        modes: Vec<ModeCatalogEntry>,
        clock: Clock,
    ) -> Self {
        let (theme, keymap) = {
            let ui = ui.borrow();
            (ui.select(active_theme), ui.select(keymap))
        };
        let mut prompt = Self {
            panel: Self::fresh_panel(theme, clock, keymap),
            agent,
            ui,
            opens_seen: 0,
            providers: Vec::new(),
            modes,
            config: None,
            views: HashMap::new(),
            fields: HashMap::new(),
        };
        prompt.config = prompt.published_config();
        prompt.refresh();
        prompt
    }

    /// Applies reloaded Modes to the Config Panel rows.
    pub(crate) fn reload_modes(&mut self, modes: Vec<ModeCatalogEntry>) {
        self.modes = modes;
        if self.config.is_some() {
            self.refresh();
        }
    }

    fn fresh_panel(theme: ActiveTheme, clock: Clock, keymap: Arc<Keymap>) -> PromptPanel<TabKey> {
        let mut panel = PromptPanel::new(theme, clock)
            .with_keymap(keymap)
            .without_dwell()
            .staying_on_commit();
        panel.set_footer(FOOTER);
        panel
    }

    /// Follows the UI Store's theme, and gives a prompt opened later the one in force.
    fn follow_theme(&mut self) {
        let active = self.ui.borrow().select(active_theme);
        self.panel.follow_theme(active);
    }

    fn published_config(&self) -> Option<Arc<ConfigState>> {
        self.agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
    }

    /// Follows the UI Store and the published config. A new opening drops every draft and starts
    /// on the first tab; an open prompt takes the providers the store lists now. The tabs are
    /// rebuilt only when something they show moved.
    pub(crate) fn sync(&mut self) {
        self.follow_theme();
        let (opens, providers) = self.ui.borrow().select(config_opening);
        let mut rebuild = false;
        if opens != self.opens_seen {
            self.opens_seen = opens;
            self.panel.clear();
            self.views.clear();
            self.config = self.published_config();
            rebuild = true;
        }
        if let Some(providers) = providers
            && providers != self.providers
        {
            self.providers = providers;
            rebuild = true;
        }
        if rebuild {
            self.refresh();
        }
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
                rows.push(setting(
                    SettingKey::AutoApproval,
                    "auto approval",
                    auto_approval_name(saved.auto_approval).to_owned(),
                    Some("Default for new sessions."),
                ));
                rows.push(setting(
                    SettingKey::DecisionModel,
                    "decision model",
                    saved
                        .decision_model
                        .as_ref()
                        .map_or_else(|| "unset".to_owned(), ToString::to_string),
                    None,
                ));
                rows.push(setting(
                    SettingKey::SandboxMode,
                    "sandbox",
                    saved.sandbox_mode.as_str().to_owned(),
                    Some(RESTART),
                ));
                (
                    rows,
                    vec![BodyLine::muted(
                        "Rules saved in miso.toml. Session rules live in /permissions. Shell rules and read roots apply on restart; the decision model applies at once.",
                    )],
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
            Field::Setting(SettingKey::AutoApproval) => (
                "auto approval".into(),
                [true, false]
                    .into_iter()
                    .map(|enabled| {
                        save(
                            auto_approval_name(enabled).to_owned(),
                            Setting::AutoApproval(enabled),
                            None,
                        )
                    })
                    .collect(),
                auto_approval_name(saved.auto_approval).to_owned(),
            ),
            Field::Setting(SettingKey::SandboxMode) => (
                "sandbox".into(),
                SandboxMode::ALL
                    .into_iter()
                    .map(|mode| {
                        save(
                            mode.as_str().to_owned(),
                            Setting::SandboxMode(mode),
                            Some(sandbox_note(mode).to_owned()),
                        )
                    })
                    .collect(),
                saved.sandbox_mode.as_str().to_owned(),
            ),
            Field::Setting(SettingKey::Model) => {
                return Some(models_values(saved.model.provider(), &saved.model, back));
            }
            Field::Provider => {
                let current = saved.model.provider();
                (
                    "provider".into(),
                    self.provider_ids()
                        .into_iter()
                        .map(|provider| Choice {
                            label: provider.as_str().to_owned(),
                            description: self.provider_description(&provider, &current),
                            action: Action::ShowModels(provider),
                        })
                        .collect(),
                    current.as_str().to_owned(),
                )
            }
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

    fn provider_ids(&self) -> Vec<ProviderId> {
        let mut ids: Vec<ProviderId> = self
            .providers
            .iter()
            .map(|entry| entry.kind.clone())
            .collect();
        for (id, _) in ProviderTable::built_in().iter() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids
    }

    fn provider_description(&self, kind: &ProviderId, current: &ProviderId) -> Option<String> {
        let status =
            self.providers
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

    // --- keys -------------------------------------------------------------------------------

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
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
        match outcome {
            Some(PanelOutcome::Commit { key, option, note }) => self.commit(key, option, &note),
            Some(PanelOutcome::Interrupt) => self.back(),
            None => {}
        }
    }

    fn editor_label(&self, tab: TabKey) -> Option<String> {
        match self.view_of(tab) {
            View::Editing(Edit::Number(key)) => Some(number_name(*key)),
            View::Editing(Edit::Add(list)) => Some(list.name().to_owned()),
            View::Editing(Edit::DecisionModel) => Some("decision model".to_owned()),
            _ => None,
        }
    }

    /// Esc: one step back, or close from a form.
    fn back(&mut self) {
        let Some(tab) = self.panel.selected() else {
            return;
        };
        match self.views.remove(&tab) {
            None | Some(View::Form) => self.ui.borrow_mut().dispatch(UiAction::CloseConfig),
            Some(View::Values(values)) => {
                self.refresh();
                self.panel.set_draft(tab, values.back, String::new());
            }
            Some(View::Editing(_)) => self.panel.close_editor(),
        }
    }

    fn commit(&mut self, tab: TabKey, option: usize, note: &str) {
        let Some(config) = self.config.clone() else {
            return;
        };
        match self.view_of(tab).clone() {
            View::Form => self.commit_form(tab, option, &config),
            View::Values(values) => self.commit_value(tab, &values, option, &config),
            View::Editing(edit) => self.commit_edit(tab, edit, option, note, &config),
        }
    }

    fn commit_form(&mut self, tab: TabKey, option: usize, config: &ConfigState) {
        let Some(&field) = self.fields.get(&tab).and_then(|fields| fields.get(option)) else {
            return;
        };
        let locked = match field {
            Field::Setting(key) => config.env_locks.contains_key(&key),
            Field::Provider => config.env_locks.contains_key(&SettingKey::Model),
            Field::Item(..) | Field::Add(_) => false,
        };
        if locked {
            return;
        }
        let edit = match field {
            Field::Setting(
                key @ (SettingKey::MaxConcurrentAgents
                | SettingKey::GitTimeout
                | SettingKey::ToolLimit(_)),
            ) => Some((Edit::Number(key), number_text(config, key))),
            Field::Setting(SettingKey::DecisionModel) => Some((
                Edit::DecisionModel,
                config
                    .saved
                    .decision_model
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            )),
            Field::Add(list) => Some((Edit::Add(list), String::new())),
            _ => None,
        };
        if let Some((edit, text)) = edit {
            self.views.insert(tab, View::Editing(edit));
            self.panel.set_editor(self.editor_label(tab), None);
            self.panel.open_editor(tab, option, text);
            return;
        }
        if let Some(values) = self.values_for(field, option, config) {
            self.show_values(tab, values);
        }
    }

    fn show_values(&mut self, tab: TabKey, values: Values) {
        let highlight = values.highlight;
        self.views.insert(tab, View::Values(values));
        self.refresh();
        self.panel.set_draft(tab, highlight, String::new());
    }

    fn commit_value(&mut self, tab: TabKey, values: &Values, option: usize, config: &ConfigState) {
        let Some(choice) = values.choices.get(option) else {
            return;
        };
        let setting = match &choice.action {
            Action::ShowModels(provider) => {
                let models = models_values(provider.clone(), &config.saved.model, values.back);
                self.show_values(tab, models);
                return;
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
    ) {
        let parsed = match edit {
            Edit::Number(key) => parse_number(key, text),
            Edit::Add(list) => parse_item(list, text).map(|item| {
                let mut items = list.items(config).to_vec();
                items.push(item);
                list.setting(items)
            }),
            Edit::DecisionModel => parse_decision_model(text),
        };
        match parsed {
            Ok(setting) => {
                self.return_to_form(tab, option);
                self.save(setting)
            }
            Err(message) => {
                self.panel.set_editor(self.editor_label(tab), Some(message));
            }
        }
    }

    fn return_to_form(&mut self, tab: TabKey, highlight: usize) {
        self.views.remove(&tab);
        self.panel.close_editor();
        self.refresh();
        self.panel.set_draft(tab, highlight, String::new());
    }

    /// Sends the setting to the Agent. A theme is also shown at once, through the UI Store.
    fn save(&mut self, setting: Setting) {
        let theme = match &setting {
            Setting::Theme(name) => Some(name.clone()),
            _ => None,
        };
        self.agent.borrow_mut().set_setting(setting);
        if let Some(name) = theme {
            let active = ActiveTheme::named(&name);
            self.ui
                .borrow_mut()
                .dispatch(UiAction::Theme(Box::new(active)));
        }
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

fn models_values(provider: ProviderId, current: &ModelId, back: usize) -> Values {
    let mut models = models_for_provider(provider.as_str());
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

fn effort_name(effort: Option<Effort>) -> &'static str {
    effort.map_or("default", Effort::as_str)
}

fn auto_approval_name(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

fn sandbox_note(mode: SandboxMode) -> &'static str {
    match mode {
        SandboxMode::On => "Sandboxed, no prompt.",
        SandboxMode::Prompt => "Prompts as before, then sandboxed.",
        SandboxMode::Off => "Not sandboxed.",
    }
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

fn parse_decision_model(text: &str) -> Result<Setting, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Setting::DecisionModel(None));
    }
    trimmed
        .parse::<ModelId>()
        .map(|id| Setting::DecisionModel(Some(id)))
        .map_err(|err| err.to_string())
}

impl Measure for ConfigPrompt {
    /// A prompt opened since the last call is rebuilt first, so the frame it opens in measures
    /// the fresh panel.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for ConfigPrompt {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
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

impl AppComponent<UiMsg, NoUserEvent> for ConfigPrompt {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
