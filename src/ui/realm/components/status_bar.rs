//! The Status Bar Component: the Model ID in force, the git branch and its diff.

use crate::ui::component::Memo;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::StatusBarProps;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Status Bar's props. A Model ID picked and not yet in force wins over the
/// Session's; before a Session is published the startup Model ID shows.
pub(crate) fn status_bar_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    startup_model: &str,
    theme: &UiTheme,
) -> StatusBarProps {
    let (pending_model, git) = ui
        .borrow()
        .select(|ui| (ui.pending_model.clone(), ui.git.clone()));
    let model = pending_model
        .map(|model| model.to_string())
        .unwrap_or_else(|| {
            agent
                .borrow()
                .select(|session| session.settings().model.to_string())
                .unwrap_or_else(|| startup_model.to_owned())
        });
    StatusBarProps {
        model,
        git,
        theme: theme.clone(),
    }
}

/// The Status Bar: selects its props from the stores in its draw and keeps its line in a `Memo`,
/// so it is rebuilt only when the Model ID, the Git Snapshot or the theme changes.
pub(crate) struct StatusBar {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    startup_model: String,
    theme: UiTheme,
    line: Memo<StatusBarProps, Arc<Line<'static>>>,
}

impl StatusBar {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        startup_model: String,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            ui,
            startup_model,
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
        let props = status_bar_props(&self.agent, &self.ui, &self.startup_model, &self.theme);
        Arc::clone(self.line.get(props, |props| Arc::new(props.line())))
    }
}

impl Component for StatusBar {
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

impl AppComponent<UiMsg, NoUserEvent> for StatusBar {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ModelId;
    use crate::ui::store::ui::UiAction;
    use crate::ui::views::footer::{DiffStat, GitSnapshot};

    fn branch(diff: Option<(u32, u32)>) -> GitSnapshot {
        GitSnapshot::Branch {
            name: "main".into(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }

    fn set_footer(ui: &Shared<UiStore>, model: &str, git: Option<GitSnapshot>) {
        let mut ui = ui.borrow_mut();
        ui.dispatch(UiAction::PendingModel(Some(
            format!("openai/{model}").parse::<ModelId>().unwrap(),
        )));
        if let Some(git) = git {
            ui.dispatch(UiAction::Git(git));
        }
    }

    fn row(model: &str, git: Option<GitSnapshot>) -> String {
        let ui = Shared::new(UiStore::default());
        set_footer(&ui, model, git);
        let mut bar = StatusBar::new(
            Shared::new(AgentStore::detached()),
            ui,
            "startup".into(),
            UiTheme::default(),
        );
        drawn(&mut bar)
    }

    /// The row the Status Bar draws.
    fn drawn(bar: &mut StatusBar) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| bar.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..40)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn an_unchanged_frame_reuses_the_line_and_a_new_model_git_or_theme_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let mut bar = StatusBar::new(
            Shared::new(AgentStore::detached()),
            ui.clone(),
            "startup".into(),
            UiTheme::default(),
        );
        set_footer(&ui, "gpt-5", None);
        assert_eq!(drawn(&mut bar), "  Model: openai/gpt-5");
        let first = bar.current_line();
        assert_eq!(drawn(&mut bar), "  Model: openai/gpt-5");
        assert!(
            Arc::ptr_eq(&bar.current_line(), &first),
            "an unchanged frame reuses the line"
        );

        set_footer(&ui, "gpt-6", None);
        assert_eq!(drawn(&mut bar), "  Model: openai/gpt-6");
        let after_model = bar.current_line();
        assert!(
            !Arc::ptr_eq(&after_model, &first),
            "a new model rebuilds the line"
        );

        set_footer(&ui, "gpt-6", Some(branch(Some((3, 1)))));
        assert_eq!(drawn(&mut bar), "  Model: openai/gpt-6   ⎇ main  (+3,-1)");
        let after_git = bar.current_line();
        assert!(
            !Arc::ptr_eq(&after_git, &after_model),
            "a new Git Snapshot rebuilds the line"
        );

        bar.set_theme(crate::ui::theme::resolve("dracula"));
        assert_eq!(drawn(&mut bar), "  Model: openai/gpt-6   ⎇ main  (+3,-1)");
        assert!(
            !Arc::ptr_eq(&bar.current_line(), &after_git),
            "a new theme rebuilds the line"
        );
    }

    #[test]
    fn the_row_shows_the_model_and_git() {
        let cases = [
            (row("gpt-5", None), "  Model: openai/gpt-5"),
            (
                row("gpt-5", Some(GitSnapshot::NoBranch)),
                "  Model: openai/gpt-5",
            ),
            (
                row("gpt-5", Some(branch(None))),
                "  Model: openai/gpt-5   ⎇ main",
            ),
            (
                row("gpt-5", Some(branch(Some((3, 1))))),
                "  Model: openai/gpt-5   ⎇ main  (+3,-1)",
            ),
            (row("bad\u{1b}[31mred", None), "  Model: openai/badred"),
        ];
        for (drawn, text) in cases {
            assert_eq!(drawn, text);
        }
    }

    #[test]
    fn the_startup_model_shows_until_a_session_or_a_pending_model_has_one() {
        let mut bar = StatusBar::new(
            Shared::new(AgentStore::detached()),
            Shared::new(UiStore::default()),
            "startup".into(),
            UiTheme::default(),
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| bar.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text: String = (0..20).map(|x| buffer[(x, 0)].symbol()).collect();
        assert_eq!(text.trim_end(), "  Model: startup");
    }
}
