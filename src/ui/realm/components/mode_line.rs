//! The Mode Line Component: the active mode, or the Exit Confirmation prompt while it is armed.

use crate::ui::component::Memo;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::ModeLineProps;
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
/// inside its window.
pub(crate) fn mode_line_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    startup_mode: &str,
    now: Instant,
    theme: &UiTheme,
) -> ModeLineProps {
    let mode = agent
        .borrow()
        .select(|session| session.live().mode().to_owned())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| startup_mode.to_owned());
    ModeLineProps {
        mode,
        exit_armed: ui.borrow().select(|ui| ui.exit.is_armed(now)),
        theme: theme.clone(),
    }
}

/// The Mode Line: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the mode, the Exit Confirmation or the theme changes.
pub(crate) struct ModeLine {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    startup_mode: String,
    clock: Clock,
    theme: UiTheme,
    line: Memo<ModeLineProps, Arc<Line<'static>>>,
}

impl ModeLine {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        startup_mode: String,
        clock: Clock,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            ui,
            startup_mode,
            clock,
            theme,
            line: Memo::new(),
        }
    }

    pub fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
    }

    /// The line for the props the stores hold now, built only when they changed since the last
    /// call; an unchanged line is the same `Arc`.
    pub(crate) fn current_line(&mut self) -> Arc<Line<'static>> {
        let props = mode_line_props(
            &self.agent,
            &self.ui,
            &self.startup_mode,
            (self.clock)(),
            &self.theme,
        );
        Arc::clone(self.line.get(props, |props| Arc::new(props.line())))
    }
}

impl Component for ModeLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.theme.secondary;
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
    use crate::ui::store::ui::UiAction;

    fn row(mode: &str, exit_armed: bool) -> String {
        let ui = Shared::new(UiStore::default());
        if exit_armed {
            ui.borrow_mut()
                .dispatch(UiAction::Exit(Some(Instant::now())));
        }
        let mut line = ModeLine::new(
            Shared::new(AgentStore::detached()),
            ui,
            mode.into(),
            system_clock(),
            UiTheme::default(),
        );
        drawn(&mut line)
    }

    /// The row the Mode Line draws.
    fn drawn(line: &mut ModeLine) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| line.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..40)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn an_unchanged_frame_reuses_the_line_and_an_armed_exit_or_new_theme_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let mut line = ModeLine::new(
            Shared::new(AgentStore::detached()),
            ui.clone(),
            "code".into(),
            system_clock(),
            UiTheme::default(),
        );
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        let first = line.current_line();
        assert_eq!(drawn(&mut line), "  ⏵⏵ code mode (shift+tab to cycle)");
        assert!(
            Arc::ptr_eq(&line.current_line(), &first),
            "an unchanged frame reuses the line"
        );

        ui.borrow_mut()
            .dispatch(UiAction::Exit(Some(Instant::now())));
        assert_eq!(drawn(&mut line), "  Press Ctrl-C again to exit");
        let armed = line.current_line();
        assert!(
            !Arc::ptr_eq(&armed, &first),
            "an armed exit rebuilds the line"
        );

        line.set_theme(crate::ui::theme::resolve("dracula"));
        assert_eq!(drawn(&mut line), "  Press Ctrl-C again to exit");
        assert!(
            !Arc::ptr_eq(&line.current_line(), &armed),
            "a new theme rebuilds the line"
        );
    }

    #[test]
    fn the_row_shows_the_mode_or_the_exit_prompt() {
        let cases = [
            (row("code", false), "  ⏵⏵ code mode (shift+tab to cycle)"),
            (row("plan", false), "  ⏵⏵ plan mode (shift+tab to cycle)"),
            (row("code", true), "  Press Ctrl-C again to exit"),
            (
                row("bad\u{1b}[31mmode", false),
                "  ⏵⏵ badmode mode (shift+tab to cycle)",
            ),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }
}
