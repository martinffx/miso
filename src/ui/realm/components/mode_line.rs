//! The Mode Line Component: the active mode, or the Exit Confirmation prompt while it is armed.

use crate::ui::component::Memo;
use crate::ui::realm::types::{AppEvent, UiMsg};
use crate::ui::store::ui::footer_facts;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::ModeLineProps;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Mode Line's props. The mode is the Session's once published (a blank mode
/// changes nothing), the startup mode before that.
pub(crate) fn mode_line_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    startup_mode: &str,
    theme: &UiTheme,
) -> ModeLineProps {
    let mode = agent
        .borrow()
        .select(|session| session.live().mode().to_owned())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| startup_mode.to_owned());
    ModeLineProps {
        mode,
        exit_armed: ui.borrow().select(footer_facts).exit_armed,
        theme: theme.clone(),
    }
}

/// The Mode Line: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the mode, the Exit Confirmation or the theme changes.
pub(crate) struct ModeLine {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    startup_mode: String,
    theme: UiTheme,
    line: Memo<ModeLineProps, Line<'static>>,
    /// How many times the line was built.
    #[cfg(test)]
    builds: usize,
}

impl ModeLine {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        startup_mode: String,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            ui,
            startup_mode,
            theme,
            line: Memo::new(),
            #[cfg(test)]
            builds: 0,
        }
    }

    pub fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
    }

    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }
}

impl Component for ModeLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let props = mode_line_props(&self.agent, &self.ui, &self.startup_mode, &self.theme);
        let style = props.theme.secondary;
        #[cfg(test)]
        let builds = &mut self.builds;
        let line = self.line.get(props, |props| {
            #[cfg(test)]
            {
                *builds += 1;
            }
            props.line()
        });
        frame.render_widget(Paragraph::new(line.clone()).style(style), area);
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

impl AppComponent<UiMsg, AppEvent> for ModeLine {
    fn on(&mut self, _ev: &Event<AppEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::ui::{FooterFacts, UiAction};

    fn row(mode: &str, exit_armed: bool) -> String {
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut()
            .dispatch(UiAction::FooterChanged(FooterFacts {
                exit_armed,
                ..FooterFacts::default()
            }));
        let mut line = ModeLine::new(
            Shared::new(AgentStore::detached()),
            ui,
            mode.into(),
            UiTheme::default(),
        );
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
    fn the_row_shows_the_mode_or_the_exit_prompt() {
        let cases = [
            (row("code", false), "code mode (shift+tab to cycle)"),
            (row("plan", false), "plan mode (shift+tab to cycle)"),
            (row("code", true), "Press Ctrl-C again to exit"),
            (
                row("bad\u{1b}[31mmode", false),
                "badmode mode (shift+tab to cycle)",
            ),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }
}
