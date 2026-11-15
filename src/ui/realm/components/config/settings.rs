//! The Settings tab body: browse the six settings, filter them by name, change one from a list
//! or a number entry, and save it with `Command::SetSetting`.
//!
//! A theme choice also returns [`UiMsg::ApplyTheme`], so the Model shows it at once; the saved
//! setting only affects the next start.

use super::BodyOutcome;
use crate::agent::protocol::{AgentError, Command};
use crate::agent::types::Effort;
use crate::config::{ConfigState, ProviderKind, Setting, SettingKey, models_for_provider};
use crate::ui::realm::slash::{ModeCatalogEntry, theme_catalog};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::{AgentStore, Shared};
use crate::ui::theme::UiTheme;
use crate::ui::views::config_settings::{
    SettingsProps, SettingsView, effort_name, saved_value, visible_keys,
};
use std::num::NonZeroUsize;
use std::sync::Arc;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::Line;
use tuirealm::ratatui::widgets::Paragraph;

/// The most agents the entry accepts.
const MAX_CONCURRENT_AGENTS: usize = 64;

const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// One entry of a list: what it shows and the setting it saves.
struct Choice {
    label: String,
    setting: Setting,
}

/// The filter and the selected row, kept while a list or entry is open so Esc and a save return
/// to the same place.
#[derive(Default)]
struct Browse {
    filter: String,
    selected: usize,
}

enum State {
    Browsing(Browse),
    Choosing {
        browse: Browse,
        key: SettingKey,
        options: Vec<Choice>,
        selected: usize,
    },
    EnteringNumber {
        browse: Browse,
        text: String,
        error: Option<String>,
    },
}

pub(super) struct SettingsBody {
    agent: Shared<AgentStore>,
    modes: Vec<ModeCatalogEntry>,
    view: SettingsView,
    state: State,
    /// The live error at open or at the last save: only a different one is shown.
    seen_error: Option<Arc<AgentError>>,
}

impl SettingsBody {
    pub(super) fn new(agent: Shared<AgentStore>, modes: Vec<ModeCatalogEntry>) -> Self {
        let mut body = Self {
            agent,
            modes,
            view: SettingsView::new(),
            state: State::Browsing(Browse::default()),
            seen_error: None,
        };
        body.seen_error = body.live_error();
        body
    }

    /// True while a list or number is open, so Tab must not switch tabs.
    pub(super) fn is_entering_text(&self) -> bool {
        !matches!(self.state, State::Browsing(_))
    }

    fn config(&self) -> Option<Arc<ConfigState>> {
        self.agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
    }

    fn live_error(&self) -> Option<Arc<AgentError>> {
        self.agent
            .borrow()
            .select(|session| session.live().error().cloned())
            .flatten()
    }

    /// The live error raised since the panel opened or the last save.
    fn new_live_error(&self) -> Option<Arc<AgentError>> {
        self.live_error().filter(|error| {
            !self
                .seen_error
                .as_ref()
                .is_some_and(|seen| Arc::ptr_eq(seen, error))
        })
    }

    fn options(&self, key: SettingKey) -> Vec<Choice> {
        match key {
            SettingKey::Theme => theme_catalog("")
                .into_iter()
                .map(|item| Choice {
                    setting: Setting::Theme(item.value.clone()),
                    label: item.value,
                })
                .collect(),
            SettingKey::Model => ProviderKind::ALL
                .iter()
                .flat_map(|kind| models_for_provider(kind.as_str()))
                .map(|model| Choice {
                    label: model.to_string(),
                    setting: Setting::Model(model),
                })
                .collect(),
            SettingKey::Mode => self
                .modes
                .iter()
                .map(|mode| Choice {
                    label: mode.id.clone(),
                    setting: Setting::Mode(mode.id.clone()),
                })
                .collect(),
            SettingKey::ReasoningEffort => std::iter::once(None)
                .chain(Effort::ALL.into_iter().map(Some))
                .map(|effort| Choice {
                    label: effort_name(effort).to_owned(),
                    setting: Setting::ReasoningEffort(effort),
                })
                .collect(),
            SettingKey::LogLevel => LOG_LEVELS
                .iter()
                .map(|name| Choice {
                    label: (*name).to_owned(),
                    setting: Setting::LogLevel((*name).to_owned()),
                })
                .collect(),
            // Shim: the panel does not edit these keys yet.
            SettingKey::MaxConcurrentAgents
            | SettingKey::GitTimeout
            | SettingKey::ToolLimit(_)
            | SettingKey::ShellRules
            | SettingKey::ReadRoots => Vec::new(),
        }
    }

    fn open(&mut self, browse: Browse, key: SettingKey, config: &ConfigState) {
        if key == SettingKey::MaxConcurrentAgents {
            self.state = State::EnteringNumber {
                browse,
                text: saved_value(config, key),
                error: None,
            };
            return;
        }
        let options = self.options(key);
        let current = saved_value(config, key);
        let selected = options
            .iter()
            .position(|choice| choice.label == current)
            .unwrap_or(0);
        self.state = State::Choosing {
            browse,
            key,
            options,
            selected,
        };
    }

    /// Send the setting to the Agent. A theme also asks the Model to show it.
    fn save(&mut self, setting: Setting) -> BodyOutcome {
        let msg = match &setting {
            Setting::Theme(name) => Some(UiMsg::ApplyTheme(name.clone())),
            _ => None,
        };
        self.seen_error = self.live_error();
        self.agent
            .borrow_mut()
            .dispatch(Command::SetSetting(setting));
        match msg {
            Some(msg) => BodyOutcome::Msg(msg),
            None => BodyOutcome::Handled,
        }
    }

    pub(super) fn on_key(&mut self, key: &KeyEvent) -> BodyOutcome {
        let typing = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        // Leaving a list or entry returns to Browsing, which is what the state falls back to.
        let state = std::mem::replace(&mut self.state, State::Browsing(Browse::default()));
        match state {
            State::Browsing(mut browse) => {
                let visible = visible_keys(&browse.filter);
                browse.selected = browse.selected.min(visible.len().saturating_sub(1));
                match key.code {
                    Key::Esc if browse.filter.is_empty() => {
                        return BodyOutcome::Close;
                    }
                    Key::Esc => browse = Browse::default(),
                    Key::Up if browse.selected == 0 => {
                        self.state = State::Browsing(browse);
                        return BodyOutcome::AboveFirstRow;
                    }
                    Key::Up => browse.selected -= 1,
                    Key::Down => {
                        browse.selected =
                            (browse.selected + 1).min(visible.len().saturating_sub(1));
                    }
                    Key::Backspace => {
                        browse.filter.pop();
                        browse.selected = 0;
                    }
                    Key::Char(ch) if typing => {
                        browse.filter.push(ch);
                        browse.selected = 0;
                    }
                    Key::Enter => {
                        if let (Some(config), Some(&setting)) =
                            (self.config(), visible.get(browse.selected))
                            && !config.env_locks.contains_key(&setting)
                        {
                            self.open(browse, setting, &config);
                            return BodyOutcome::Handled;
                        }
                    }
                    _ => {}
                }
                self.state = State::Browsing(browse);
            }
            State::Choosing {
                browse,
                key: setting,
                options,
                mut selected,
            } => match key.code {
                Key::Esc => self.state = State::Browsing(browse),
                Key::Enter => {
                    self.state = State::Browsing(browse);
                    if let Some(choice) = options.get(selected) {
                        return self.save(choice.setting.clone());
                    }
                }
                code => {
                    match code {
                        Key::Up => selected = selected.saturating_sub(1),
                        Key::Down => selected = (selected + 1).min(options.len().saturating_sub(1)),
                        _ => {}
                    }
                    self.state = State::Choosing {
                        browse,
                        key: setting,
                        options,
                        selected,
                    };
                }
            },
            State::EnteringNumber {
                browse,
                mut text,
                mut error,
            } => {
                match key.code {
                    Key::Esc => {
                        self.state = State::Browsing(browse);
                        return BodyOutcome::Handled;
                    }
                    Key::Backspace => {
                        text.pop();
                        error = None;
                    }
                    Key::Char(ch) if typing => {
                        text.push(ch);
                        error = None;
                    }
                    Key::Enter => match text.trim().parse::<NonZeroUsize>() {
                        Ok(count) if count.get() <= MAX_CONCURRENT_AGENTS => {
                            self.state = State::Browsing(browse);
                            return self.save(Setting::MaxConcurrentAgents(count));
                        }
                        _ => {
                            error = Some(format!(
                                "enter a whole number from 1 to {MAX_CONCURRENT_AGENTS}"
                            ));
                        }
                    },
                    _ => {}
                }
                self.state = State::EnteringNumber {
                    browse,
                    text,
                    error,
                };
            }
        }
        BodyOutcome::Handled
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &UiTheme) {
        let config = self.config();
        let live_error = self.new_live_error();
        let mut lines: Vec<Line<'static>> = Vec::new();
        let hint = match &mut self.state {
            State::Browsing(browse) => {
                match config {
                    None => {
                        lines.push(Line::styled("Settings are not loaded yet", theme.secondary))
                    }
                    Some(config) => {
                        let count = visible_keys(&browse.filter).len();
                        browse.selected = browse.selected.min(count.saturating_sub(1));
                        if !browse.filter.is_empty() {
                            lines.push(Line::styled(
                                format!("Filter: {}", browse.filter),
                                theme.secondary,
                            ));
                        }
                        if count == 0 {
                            lines.push(Line::styled("No matching settings", theme.secondary));
                        }
                        let props = SettingsProps {
                            config,
                            filter: browse.filter.clone(),
                            selected: browse.selected,
                            theme: theme.clone(),
                        };
                        lines.extend(self.view.lines(props, area.width).iter().cloned());
                    }
                }
                "type to filter · ↑↓ select · Enter change · Esc close"
            }
            State::Choosing {
                key,
                options,
                selected,
                ..
            } => {
                lines.push(Line::styled(format!("Choose {key}"), theme.secondary));
                let room = usize::from(area.height).saturating_sub(3).max(1);
                *selected = (*selected).min(options.len().saturating_sub(1));
                let start = (*selected + 1).saturating_sub(room);
                for (at, choice) in options.iter().enumerate().skip(start).take(room) {
                    let (marker, style) = if at == *selected {
                        ("> ", theme.accent_bold)
                    } else {
                        ("  ", Style::default())
                    };
                    lines.push(Line::styled(format!("{marker}{}", choice.label), style));
                }
                "↑↓ select · Enter save · Esc back"
            }
            State::EnteringNumber { text, error, .. } => {
                lines.push(Line::styled(
                    format!("{}: {text}█", SettingKey::MaxConcurrentAgents),
                    theme.accent_bold,
                ));
                if let Some(error) = error {
                    lines.push(Line::styled(error.clone(), theme.error_accent));
                }
                "Enter save · Esc back"
            }
        };
        if let Some(error) = live_error {
            lines.push(Line::styled(
                format!("Agent error: {error}"),
                theme.error_accent,
            ));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(hint, theme.secondary));
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnvLock;
    use crate::ui::store::test_support::LiveFixture;
    use std::collections::BTreeMap;
    use std::path::Path;
    use tokio::sync::mpsc::UnboundedReceiver;
    use tuirealm::ratatui::Terminal;
    use tuirealm::ratatui::backend::TestBackend;

    struct Rig {
        fixture: LiveFixture,
        agent: Shared<AgentStore>,
        rx: UnboundedReceiver<Command>,
        body: SettingsBody,
    }

    fn config(env_locks: BTreeMap<SettingKey, EnvLock>) -> ConfigState {
        ConfigState::for_test(env_locks, Path::new("/cfg/miso.toml"))
    }

    impl Rig {
        fn new(config: ConfigState) -> Self {
            let mut fixture = LiveFixture::new();
            fixture
                .live
                .update(|session| session.live_mut().set_config(Arc::new(config)));
            Self::over(fixture)
        }

        fn over(fixture: LiveFixture) -> Self {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let mut store = AgentStore::new(fixture.view.clone(), tx);
            store.pin_root();
            let agent = Shared::new(store);
            let modes = vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ];
            let body = SettingsBody::new(agent.clone(), modes);
            Self {
                fixture,
                agent,
                rx,
                body,
            }
        }

        fn press(&mut self, code: Key) -> BodyOutcome {
            self.body.on_key(&KeyEvent {
                code,
                modifiers: KeyModifiers::NONE,
            })
        }

        fn type_text(&mut self, text: &str) {
            for ch in text.chars() {
                self.press(Key::Char(ch));
            }
        }

        fn commands(&mut self) -> Vec<Command> {
            std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
        }

        fn draw(&mut self) -> String {
            let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
            terminal
                .draw(|frame| self.body.draw(frame, frame.area(), &UiTheme::default()))
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        }

        /// The drawn line that contains `text`.
        fn line(&mut self, text: &str) -> String {
            let frame = self.draw();
            frame
                .lines()
                .find(|line| line.contains(text))
                .unwrap_or_else(|| panic!("no line with {text:?} in\n{frame}"))
                .to_owned()
        }

        /// Publish a live error and pin it, as the Agent and the frame do.
        fn publish_error(&mut self) {
            self.fixture.live.update(|session| {
                session
                    .live_mut()
                    .set_error(AgentError::Config("not allowed".into()));
            });
            self.agent.borrow_mut().pin_root();
        }
    }

    fn handled(key: BodyOutcome) -> bool {
        matches!(key, BodyOutcome::Handled)
    }

    #[test]
    fn typing_filters_the_rows_by_name() {
        let mut rig = Rig::new(config(Default::default()));
        let all = rig.draw();
        for name in ["theme", "model", "mode", "reasoning_effort", "log_level"] {
            assert!(all.contains(name), "{name} missing from\n{all}");
        }
        rig.type_text("mo");
        let frame = rig.draw();
        assert!(frame.contains("Filter: mo"), "{frame}");
        assert!(frame.contains("model") && frame.contains("mode"), "{frame}");
        assert!(!frame.contains("log_level") && !frame.contains("theme"));
        rig.type_text("zz");
        assert!(rig.draw().contains("No matching settings"));
    }

    #[test]
    fn choosing_a_non_theme_value_dispatches_it_and_returns_to_the_rows() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("effort");
        assert!(handled(rig.press(Key::Enter)));
        let frame = rig.draw();
        assert!(frame.contains("Choose reasoning_effort"), "{frame}");
        for choice in ["default", "low", "medium", "high"] {
            assert!(frame.contains(choice), "{choice} missing from\n{frame}");
        }
        rig.press(Key::Down);
        assert!(handled(rig.press(Key::Enter)));
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::ReasoningEffort(Some(
                Effort::Low
            )))]
        );
        assert!(rig.draw().contains("Filter: effort"));

        rig.press(Key::Esc);
        rig.type_text("log");
        rig.press(Key::Enter);
        rig.press(Key::Down);
        rig.press(Key::Enter);
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::LogLevel("debug".into()))]
        );
    }

    #[test]
    fn effort_opens_on_the_saved_value_and_default_saves_none() {
        let mut saved = config(Default::default());
        Arc::make_mut(&mut saved.saved).reasoning_effort = Some(Effort::High);
        let mut rig = Rig::new(saved);
        assert!(rig.line("reasoning_effort").contains("high"));
        rig.type_text("effort");
        rig.press(Key::Enter);
        assert!(rig.line("> ").contains("high"));
        for _ in 0..3 {
            rig.press(Key::Up);
        }
        assert!(rig.line("> ").contains("default"));
        rig.press(Key::Enter);
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::ReasoningEffort(None))]
        );
        assert!(rig.line("reasoning_effort").contains("high"));
    }

    #[test]
    fn choosing_a_theme_returns_apply_theme_and_dispatches_it() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("theme");
        rig.press(Key::Enter);
        rig.press(Key::Down);
        rig.press(Key::Down);
        let key = rig.press(Key::Enter);
        assert!(matches!(
            key,
            BodyOutcome::Msg(UiMsg::ApplyTheme(ref name)) if name == "dracula"
        ));
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::Theme("dracula".into()))]
        );
    }

    #[test]
    fn a_mode_choice_lists_the_modes() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("mode");
        rig.press(Key::Down);
        rig.press(Key::Enter);
        assert!(rig.draw().contains("Choose mode"));
        rig.press(Key::Down);
        rig.press(Key::Enter);
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::Mode("plan".into()))]
        );
    }

    #[test]
    fn a_number_that_is_not_above_zero_shows_an_error_and_dispatches_nothing() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("max");
        rig.press(Key::Enter);
        assert!(rig.draw().contains("agents.max_concurrent: 4"));
        rig.press(Key::Backspace);
        rig.type_text("abc");
        rig.press(Key::Enter);
        assert!(rig.draw().contains("enter a whole number from 1 to 64"));
        for _ in 0..3 {
            rig.press(Key::Backspace);
        }
        rig.type_text("0");
        rig.press(Key::Enter);
        assert!(rig.draw().contains("enter a whole number from 1 to 64"));
        assert!(rig.commands().is_empty());

        // Typing clears the error; a valid number saves.
        rig.press(Key::Backspace);
        assert!(!rig.draw().contains("enter a whole number"));
        rig.type_text("6");
        rig.press(Key::Enter);
        assert_eq!(
            rig.commands(),
            vec![Command::SetSetting(Setting::MaxConcurrentAgents(
                NonZeroUsize::new(6).unwrap()
            ))]
        );
        assert!(rig.draw().contains("Filter: max"));
    }

    #[test]
    fn a_locked_row_names_its_variable_and_value_and_cannot_be_opened() {
        let locks = BTreeMap::from([(
            SettingKey::LogLevel,
            EnvLock {
                var: "RUST_LOG",
                value: "debug".into(),
            },
        )]);
        let mut rig = Rig::new(config(locks));
        let row = rig.line("log_level");
        assert!(
            row.contains("debug") && row.contains("set by RUST_LOG"),
            "{row}"
        );
        rig.type_text("log");
        assert!(handled(rig.press(Key::Enter)));
        assert!(!rig.draw().contains("Choose"));
        assert!(rig.commands().is_empty());
    }

    #[test]
    fn restart_only_rows_are_marked() {
        let mut rig = Rig::new(config(Default::default()));
        assert!(rig.line("log_level").contains("applies on restart"));
        assert!(
            rig.line("agents.max_concurrent")
                .contains("applies on restart")
        );
        assert!(!rig.line("theme").contains("applies on restart"));
    }

    #[test]
    fn a_save_error_shows_on_its_row() {
        let mut failed = config(Default::default());
        failed.save_error = Some(Arc::new((SettingKey::Theme, "disk full".into())));
        let mut rig = Rig::new(failed);
        assert!(rig.line("theme").contains("not saved: disk full"));
        assert!(!rig.line("model").contains("not saved"));
    }

    #[test]
    fn escape_steps_back_one_layer_at_a_time() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("mo");
        rig.press(Key::Down);
        rig.press(Key::Enter);
        assert!(rig.draw().contains("Choose mode"));
        assert!(rig.body.is_entering_text());

        // Back to the rows with the filter and the cursor on `mode`.
        assert!(handled(rig.press(Key::Esc)));
        assert!(!rig.body.is_entering_text());
        let frame = rig.draw();
        assert!(frame.contains("Filter: mo"), "{frame}");
        assert!(rig.line("> ").contains("mode"));
        assert!(!rig.line("> ").contains("model"));

        // Then the filter clears, then the panel closes.
        assert!(handled(rig.press(Key::Esc)));
        assert!(!rig.draw().contains("Filter:"));
        assert!(matches!(rig.press(Key::Esc), BodyOutcome::Close));
    }

    #[test]
    fn escape_from_a_number_entry_keeps_the_filter() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("max");
        rig.press(Key::Enter);
        assert!(rig.body.is_entering_text());
        assert!(handled(rig.press(Key::Esc)));
        assert!(rig.draw().contains("Filter: max"));
        assert!(rig.commands().is_empty());
    }

    #[test]
    fn up_on_the_first_row_leaves_for_the_tab_row() {
        let mut rig = Rig::new(config(Default::default()));
        assert!(matches!(rig.press(Key::Up), BodyOutcome::AboveFirstRow));
    }

    #[test]
    fn drawing_twice_gives_the_same_buffer() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("mo");
        assert_eq!(rig.draw(), rig.draw());
    }

    #[test]
    fn a_live_error_raised_after_a_save_is_shown() {
        let mut rig = Rig::new(config(Default::default()));
        rig.type_text("log");
        rig.press(Key::Enter);
        rig.press(Key::Down);
        rig.press(Key::Enter);
        assert!(!rig.draw().contains("not allowed"));
        rig.publish_error();
        assert!(rig.draw().contains("Config error: not allowed"));
    }

    #[test]
    fn a_live_error_from_before_the_panel_opened_is_not_shown() {
        let mut fixture = LiveFixture::new();
        fixture.live.update(|session| {
            session
                .live_mut()
                .set_error(AgentError::Config("old".into()));
        });
        let mut rig = Rig::over(fixture);
        assert!(!rig.draw().contains("old"));
    }

    #[test]
    fn a_live_error_from_before_a_save_is_not_shown_after_it() {
        let mut rig = Rig::new(config(Default::default()));
        rig.publish_error();
        assert!(rig.draw().contains("not allowed"));
        rig.type_text("log");
        rig.press(Key::Enter);
        rig.press(Key::Enter);
        assert!(!rig.draw().contains("not allowed"));
    }

    #[test]
    fn without_a_config_the_tab_says_so() {
        let mut rig = Rig::over(LiveFixture::new());
        assert!(rig.draw().contains("Settings are not loaded yet"));
        assert!(handled(rig.press(Key::Enter)));
    }
}
