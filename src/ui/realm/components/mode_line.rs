//! The Mode Line Component: the active mode, or the Exit Confirmation prompt while it is armed.

use crate::ui::component::Memo;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{auto_approval, mode, yolo};
use crate::ui::store::ui::{exit_armed, key_hints, theme};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{ModeLineKeys, ModeLineProps};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use std::time::Instant;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Mode Line's props. The mode is the Session's once published (a blank mode
/// changes nothing), the startup mode before that. The Exit Confirmation is armed while `now` is
/// inside its window and the draft is the one it was armed on.
pub(crate) fn mode_line_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    composer: &Shared<ComposerStore>,
    startup_mode: &str,
    now: Instant,
    theme: &UiTheme,
) -> ModeLineProps {
    let agent = agent.borrow();
    ModeLineProps {
        mode: mode(&agent, startup_mode),
        exit_armed: {
            let draft = composer.borrow().draft().clone();
            ui.borrow().select(|ui| exit_armed(ui, now, &draft))
        },
        keys: {
            let hints = ui.borrow().select(key_hints);
            ModeLineKeys {
                exit: hints.exit,
                cycle: hints.cycle,
            }
        },
        yolo: yolo(&agent),
        auto_approval: auto_approval(&agent),
        theme: theme.clone(),
    }
}

/// The Mode Line: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the mode, the Exit Confirmation, Yolo Mode, `auto_approval` or the
/// theme changes.
pub(crate) struct ModeLine {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    startup_mode: String,
    clock: Clock,
    line: Memo<ModeLineProps, Arc<Line<'static>>>,
}

impl ModeLine {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        composer: Shared<ComposerStore>,
        startup_mode: String,
        clock: Clock,
    ) -> Self {
        Self {
            agent,
            ui,
            composer,
            startup_mode,
            clock,
            line: Memo::new(),
        }
    }

    /// The line for the props the stores hold now, built only when they changed since the last
    /// call; an unchanged line is the same `Arc`.
    pub(crate) fn current_line(&mut self) -> Arc<Line<'static>> {
        let props = mode_line_props(
            &self.agent,
            &self.ui,
            &self.composer,
            &self.startup_mode,
            (self.clock)(),
            &self.ui.borrow().select(theme),
        );
        Arc::clone(self.line.get(props, |props| Arc::new(props.line())))
    }
}

impl Component for ModeLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.ui.borrow().select(theme).secondary;
        let line = Line::clone(&self.current_line());
        frame.render_widget(Paragraph::new(line).style(style), area);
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

impl AppComponent<UiMsg, NoUserEvent> for ModeLine {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::components::prompt::system_clock;
    use crate::ui::store::ui::{ActiveTheme, UiAction};

    fn composer() -> Shared<ComposerStore> {
        Shared::new(ComposerStore::new(Arc::default()))
    }

    fn arm_exit(ui: &Shared<UiStore>, composer: &Shared<ComposerStore>) {
        let draft = composer.borrow().draft().clone();
        ui.borrow_mut().dispatch(UiAction::ArmExit {
            at: Instant::now(),
            draft,
        });
    }

    fn row(mode: &str, exit_armed: bool) -> String {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        if exit_armed {
            arm_exit(&ui, &composer);
        }
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            mode.into(),
            system_clock(),
        );
        drawn(&mut line)
    }

    /// The row the Mode Line draws.
    fn drawn(line: &mut ModeLine) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 1)).unwrap();
        terminal
            .draw(|frame| line.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..60)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn an_unchanged_frame_reuses_the_line_and_an_armed_exit_or_new_theme_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            system_clock(),
        );
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        let first = line.current_line();
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        assert!(
            Arc::ptr_eq(&line.current_line(), &first),
            "an unchanged frame reuses the line"
        );

        arm_exit(&ui, &composer);
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");
        let armed = line.current_line();
        assert!(
            !Arc::ptr_eq(&armed, &first),
            "an armed exit rebuilds the line"
        );

        ui.borrow_mut()
            .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");
        assert!(
            !Arc::ptr_eq(&line.current_line(), &armed),
            "a new theme rebuilds the line"
        );
    }

    #[test]
    fn an_edit_of_the_draft_takes_the_exit_prompt_away() {
        let ui = Shared::new(UiStore::default());
        let composer = composer();
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui.clone(),
            composer.clone(),
            "code".into(),
            system_clock(),
        );
        arm_exit(&ui, &composer);
        assert_eq!(drawn(&mut line), "  Press ctrl+c again to exit");

        composer.borrow_mut().edit("x", 1);

        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    fn rebound(entries: &[(&str, &str)]) -> Shared<UiStore> {
        let table: toml::Table = entries
            .iter()
            .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
            .collect();
        let keymap = crate::keymap::Keymap::parse(Some(&table)).unwrap();
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Keymap(Arc::new(keymap)));
        ui
    }

    fn row_with(ui: Shared<UiStore>, armed: bool) -> String {
        let composer = composer();
        if armed {
            arm_exit(&ui, &composer);
        }
        let mut line = ModeLine::new(
            Shared::new(crate::ui::store::test_support::detached()),
            ui,
            composer,
            "code".into(),
            system_clock(),
        );
        drawn(&mut line)
    }

    #[test]
    fn a_rebound_cycle_mode_shows_its_key() {
        let ui = rebound(&[("composer.cycle_mode", "ctrl+y")]);
        assert_eq!(row_with(ui, false), "  ⏵⏵ code mode (ctrl+y to cycle)");
    }

    #[test]
    fn a_rebound_cancel_shows_its_key_in_the_exit_prompt() {
        let ui = rebound(&[("composer.cancel", "ctrl+q")]);
        assert_eq!(row_with(ui, true), "  Press ctrl+q again to exit");
    }

    #[test]
    fn an_unbound_cycle_mode_drops_the_hint() {
        let ui = rebound(&[("composer.cycle_mode", "none")]);
        assert_eq!(row_with(ui, false), "  ⏵⏵ code mode");
    }

    #[test]
    fn an_unbound_cancel_omits_the_exit_prompt_key() {
        let ui = rebound(&[("composer.cancel", "none")]);
        assert_eq!(row_with(ui, true), "  ⏵⏵ code mode (shift+tab to cycle)");
    }

    #[test]
    fn the_row_shows_the_mode_or_the_exit_prompt() {
        let cases = [
            (row("code", false), "  ⏵⏵ code mode (shift+tab to cycle)"),
            (row("plan", false), "  ⏵⏵ plan mode (shift+tab to cycle)"),
            (row("code", true), "  Press ctrl+c again to exit"),
            (
                row("bad\u{1b}[31mmode", false),
                "  ⏵⏵ badmode mode (shift+tab to cycle)",
            ),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }

    #[test]
    fn auto_badge_follows_the_root_sessions_auto_approval_flag() {
        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        let agent = Shared::new(fixture.store());
        let ui = Shared::new(UiStore::default());
        let mut line = ModeLine::new(agent.clone(), ui, composer(), "code".into(), system_clock());

        let before = line.current_line();
        assert!(!drawn(&mut line).contains("auto"));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();

        let after_on = line.current_line();
        assert!(!Arc::ptr_eq(&after_on, &before));
        assert!(drawn(&mut line).contains("auto"), "{}", drawn(&mut line));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(false)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert!(!drawn(&mut line).contains("auto"));
    }

    #[test]
    fn yolo_badge_follows_the_root_sessions_yolo_flag() {
        let mut fixture = crate::ui::store::test_support::LiveFixture::new();
        let agent = Shared::new(fixture.store());
        let ui = Shared::new(UiStore::default());
        let mut line = ModeLine::new(agent.clone(), ui, composer(), "code".into(), system_clock());

        let before = line.current_line();
        assert!(!drawn(&mut line).contains("yolo"));

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_yolo(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();

        let after_on = line.current_line();
        assert!(!Arc::ptr_eq(&after_on, &before));
        assert!(Arc::ptr_eq(&line.current_line(), &after_on));
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · yolo"
        );

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · yolo · auto"
        );

        fixture.edit(|session| {
            crate::agent::types::apply_decider(session, |s| s.set_yolo(false)).unwrap();
        });
        agent.borrow_mut().drain_inbound();
        agent.borrow_mut().pin_root();
        assert_eq!(
            drawn(&mut line),
            "  ⏵⏵ code mode (shift+tab to cycle) · auto"
        );
    }
}
