//! The Config Panel: a full-screen Panel with a tab row across the top and one body per tab.
//!
//! [`ConfigPanel`] owns the active tab and whether the keys are on the tab row. A body answers
//! each key with a [`BodyOutcome`], so the panel decides what Esc and an upward key mean without
//! knowing the body's rows.

mod agents;
mod settings;

use crate::agent::protocol::ConfigTab;
use crate::agent::shell_permissions::ShellRules;
use crate::ui::realm::agents::AgentViews;
use crate::ui::realm::components::permissions::PermissionsPanel;
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::{AgentStore, Shared};
use crate::ui::theme::UiTheme;
use crate::ui::views::config_settings::effort_name;
use crate::ui::views::{ConfigStatusProps, PermissionsSources, StatusStartup};
use agents::AgentsBody;
use settings::SettingsBody;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::{Constraint, Layout, Rect};
use tuirealm::ratatui::style::Modifier;
use tuirealm::ratatui::text::{Line, Span};
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;

const TABS: [ConfigTab; 4] = [
    ConfigTab::Settings,
    ConfigTab::Status,
    ConfigTab::Permissions,
    ConfigTab::Agents,
];

/// What a tab body did with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyOutcome {
    /// The body used the key, or ignored it.
    Handled,
    /// The body is browsing and Esc leaves the Config Panel.
    Close,
    /// Up was pressed on the body's first row: the keys move to the tab row.
    AboveFirstRow,
}

/// What a body made of a key: an outcome for the panel, or a message for the Model.
pub(super) enum BodyKey {
    Body(BodyOutcome),
    Msg(UiMsg),
}

/// Selector: the Status tab's facts from the pinned root Session and the startup facts.
pub(crate) fn status_props(
    agent: &Shared<AgentStore>,
    startup: &StatusStartup,
) -> Option<ConfigStatusProps> {
    agent.borrow().select(|session| {
        let settings = session.settings();
        let mode = Some(session.live().mode())
            .filter(|mode| !mode.is_empty())
            .unwrap_or(&startup.mode);
        ConfigStatusProps {
            version: env!("CARGO_PKG_VERSION"),
            config_path: session
                .live()
                .config()
                .map(|config| config.path.display().to_string()),
            provider: settings.model.provider().to_string(),
            model: settings.model.model().to_string(),
            mode: mode.to_owned(),
            reasoning_effort: settings
                .reasoning_effort
                .map(|effort| effort_name(Some(effort))),
            auth_source: startup.auth_source.clone(),
            workspace_root: startup.workspace_root.clone(),
            session_id: session.id().to_string(),
        }
    })
}

fn label(tab: ConfigTab) -> &'static str {
    match tab {
        ConfigTab::Settings => "Settings",
        ConfigTab::Status => "Status",
        ConfigTab::Permissions => "Permissions",
        ConfigTab::Agents => "Agents",
    }
}

pub(crate) struct ConfigPanel {
    tab: ConfigTab,
    /// True while the keys are on the tab row and not on the body.
    on_tab_row: bool,
    theme: UiTheme,
    agent: Shared<AgentStore>,
    startup: StatusStartup,
    permissions: PermissionsPanel,
    agents: AgentsBody,
    settings: SettingsBody,
}

impl ConfigPanel {
    pub(crate) fn new(
        tab: ConfigTab,
        agent: Shared<AgentStore>,
        children: Shared<AgentViews>,
        sources: Arc<PermissionsSources>,
        startup: StatusStartup,
        modes: Vec<ModeCatalogEntry>,
        theme: UiTheme,
    ) -> Self {
        Self {
            tab,
            on_tab_row: false,
            permissions: PermissionsPanel::new(agent.clone(), sources, theme.clone()),
            agents: AgentsBody::new(children),
            settings: SettingsBody::new(agent.clone(), modes),
            agent,
            startup,
            theme,
        }
    }

    /// Show another tab, with the keys on its body.
    pub(crate) fn select_tab(&mut self, tab: ConfigTab) {
        self.tab = tab;
        self.on_tab_row = false;
    }

    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.permissions.set_theme(theme.clone());
        self.theme = theme;
    }

    fn step(&mut self, forward: bool) {
        let at = TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let next = if forward {
            (at + 1) % TABS.len()
        } else {
            (at + TABS.len() - 1) % TABS.len()
        };
        self.tab = TABS[next];
    }

    fn body_entering_text(&self) -> bool {
        match self.tab {
            ConfigTab::Permissions => self.permissions.is_entering_text(),
            ConfigTab::Settings => self.settings.is_entering_text(),
            ConfigTab::Status | ConfigTab::Agents => false,
        }
    }

    /// Handle a key, with the Permissions body given the Session rules now in force.
    pub(crate) fn on_key(&mut self, key: &KeyEvent, session: &ShellRules) -> Option<UiMsg> {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if plain && !self.body_entering_text() {
            match key.code {
                Key::Tab if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                    self.step(true);
                    return None;
                }
                Key::Tab | Key::BackTab => {
                    self.step(false);
                    return None;
                }
                _ => {}
            }
        }
        if self.on_tab_row {
            match key.code {
                Key::Left => self.step(false),
                Key::Right => self.step(true),
                Key::Down => self.on_tab_row = false,
                Key::Esc => return Some(UiMsg::ConfigClose),
                _ => {}
            }
            return None;
        }
        let outcome = match self.tab {
            ConfigTab::Permissions => self.permissions.on_key(key, session),
            ConfigTab::Agents => match self.agents.on_key(key) {
                BodyKey::Body(outcome) => outcome,
                BodyKey::Msg(msg) => return Some(msg),
            },
            ConfigTab::Settings => match self.settings.on_key(key) {
                BodyKey::Body(outcome) => outcome,
                BodyKey::Msg(msg) => return Some(msg),
            },
            ConfigTab::Status => match key.code {
                Key::Esc => BodyOutcome::Close,
                Key::Up => BodyOutcome::AboveFirstRow,
                _ => BodyOutcome::Handled,
            },
        };
        match outcome {
            BodyOutcome::Handled => None,
            BodyOutcome::Close => Some(UiMsg::ConfigClose),
            BodyOutcome::AboveFirstRow => {
                self.on_tab_row = true;
                None
            }
        }
    }

    fn tab_row(&self) -> Line<'static> {
        let mut spans = Vec::new();
        for tab in TABS {
            let style = if tab == self.tab {
                let style = self.theme.accent_bold;
                if self.on_tab_row {
                    style.add_modifier(Modifier::REVERSED)
                } else {
                    style
                }
            } else {
                self.theme.secondary
            };
            spans.push(Span::styled(format!(" {} ", label(tab)), style));
            spans.push(Span::raw(" "));
        }
        Line::from(spans)
    }
}

impl Component for ConfigPanel {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let [tabs, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
        frame.render_widget(Paragraph::new(self.tab_row()), tabs);
        match self.tab {
            ConfigTab::Permissions => self.permissions.draw(frame, body),
            ConfigTab::Status => {
                if let Some(props) = status_props(&self.agent, &self.startup) {
                    frame.render_widget(Paragraph::new(props.lines(&self.theme)), body);
                }
            }
            ConfigTab::Agents => self.agents.draw(frame, body, &self.theme),
            ConfigTab::Settings => self.settings.draw(frame, body, &self.theme),
        }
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

impl AppComponent<UiMsg, NoUserEvent> for ConfigPanel {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        let session = self.permissions.session_rules();
        self.on_key(key, &session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;

    fn key(code: Key) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn panel(tab: ConfigTab) -> ConfigPanel {
        let fixture = crate::ui::store::test_support::LiveFixture::new();
        build_panel(tab, &fixture)
    }

    /// A panel over a Session that has published its config, with the fixture to keep alive.
    fn panel_with_config(
        tab: ConfigTab,
    ) -> (ConfigPanel, crate::ui::store::test_support::LiveFixture) {
        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        fixture.live.update(|session| {
            session
                .live_mut()
                .set_config(Arc::new(crate::config::ConfigState::for_test(
                    Default::default(),
                    std::path::Path::new("/cfg/miso.toml"),
                )));
        });
        (build_panel(tab, &fixture), fixture)
    }

    fn build_panel(
        tab: ConfigTab,
        fixture: &crate::ui::store::test_support::LiveFixture,
    ) -> ConfigPanel {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        ConfigPanel::new(
            tab,
            Shared::new(store),
            Shared::default(),
            Arc::new(PermissionsSources::default()),
            StatusStartup::default(),
            vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            UiTheme::default(),
        )
    }

    fn press(panel: &mut ConfigPanel, code: Key) -> Option<UiMsg> {
        panel.on_key(&key(code), &ShellRules::default())
    }

    /// Draws the panel and returns its rows as text, plus the text of the row-0 cells that are
    /// reversed (the focused tab).
    fn draw(panel: &mut ConfigPanel) -> (String, String) {
        use tuirealm::ratatui::Terminal;
        use tuirealm::ratatui::backend::TestBackend;
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| panel.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let area = buffer.area;
        let text = (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let reversed = (0..area.width)
            .map(|x| &buffer[(x, 0)])
            .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
            .map(|cell| cell.symbol())
            .collect::<String>();
        (text, reversed.trim().to_owned())
    }

    /// The text only a tab's body draws.
    fn marker(tab: ConfigTab) -> &'static str {
        match tab {
            ConfigTab::Settings => "type to filter",
            ConfigTab::Status => "Version",
            ConfigTab::Permissions => "Session rules",
            ConfigTab::Agents => "No agents",
        }
    }

    fn assert_shows(panel: &mut ConfigPanel, tab: ConfigTab) {
        let (text, _) = draw(panel);
        for other in TABS {
            assert_eq!(
                text.contains(marker(other)),
                other == tab,
                "{other:?} body vs {tab:?}:\n{text}"
            );
        }
    }

    #[test]
    fn tab_and_shift_tab_cycle_the_tabs() {
        let mut panel = panel(ConfigTab::Settings);
        assert_shows(&mut panel, ConfigTab::Settings);
        for expected in [
            ConfigTab::Status,
            ConfigTab::Permissions,
            ConfigTab::Agents,
            ConfigTab::Settings,
        ] {
            press(&mut panel, Key::Tab);
            assert_shows(&mut panel, expected);
        }
        press(&mut panel, Key::BackTab);
        assert_shows(&mut panel, ConfigTab::Agents);
        let shifted = KeyEvent {
            code: Key::Tab,
            modifiers: KeyModifiers::SHIFT,
        };
        panel.on_key(&shifted, &ShellRules::default());
        assert_shows(&mut panel, ConfigTab::Permissions);
    }

    #[test]
    fn up_on_the_first_row_focuses_the_tab_row_where_arrows_switch_tabs() {
        let mut panel = panel(ConfigTab::Permissions);
        assert_eq!(draw(&mut panel).1, "");
        assert_eq!(press(&mut panel, Key::Up), None);
        assert_eq!(draw(&mut panel).1, "Permissions");

        press(&mut panel, Key::Left);
        assert_eq!(draw(&mut panel).1, "Status");
        assert_shows(&mut panel, ConfigTab::Status);
        press(&mut panel, Key::Right);
        press(&mut panel, Key::Right);
        assert_eq!(draw(&mut panel).1, "Agents");
        assert_shows(&mut panel, ConfigTab::Agents);

        press(&mut panel, Key::Down);
        assert_eq!(draw(&mut panel).1, "");
    }

    #[test]
    fn escape_on_the_tab_row_and_in_a_browsing_body_closes() {
        let mut panel = panel(ConfigTab::Permissions);
        assert_eq!(press(&mut panel, Key::Esc), Some(UiMsg::ConfigClose));
        press(&mut panel, Key::Up);
        assert_eq!(press(&mut panel, Key::Esc), Some(UiMsg::ConfigClose));
    }

    #[test]
    fn tab_while_adding_a_rule_stays_in_the_body() {
        let mut panel = panel(ConfigTab::Permissions);
        press(&mut panel, Key::Char('a'));
        press(&mut panel, Key::Tab);
        assert_shows(&mut panel, ConfigTab::Permissions);
        // Esc cancels the entry only, then Tab switches again.
        assert_eq!(press(&mut panel, Key::Esc), None);
        press(&mut panel, Key::Tab);
        assert_shows(&mut panel, ConfigTab::Agents);
    }

    #[test]
    fn tab_while_choosing_a_setting_stays_in_the_body_but_not_while_browsing() {
        let (mut panel, _fixture) = panel_with_config(ConfigTab::Settings);
        // A filter alone does not hold Tab.
        press(&mut panel, Key::Char('t'));
        press(&mut panel, Key::Tab);
        assert_shows(&mut panel, ConfigTab::Status);
        press(&mut panel, Key::BackTab);
        assert_shows(&mut panel, ConfigTab::Settings);

        // A list in progress does.
        press(&mut panel, Key::Enter);
        press(&mut panel, Key::Tab);
        assert!(draw(&mut panel).0.contains("Choose theme"));
        assert_eq!(press(&mut panel, Key::Esc), None);
        press(&mut panel, Key::Tab);
        assert_shows(&mut panel, ConfigTab::Status);
    }

    #[test]
    fn selecting_a_tab_returns_the_keys_to_the_body() {
        let mut panel = panel(ConfigTab::Settings);
        press(&mut panel, Key::Up);
        assert_eq!(draw(&mut panel).1, "Settings");
        panel.select_tab(ConfigTab::Permissions);
        assert_shows(&mut panel, ConfigTab::Permissions);
        assert_eq!(draw(&mut panel).1, "");
    }
}
