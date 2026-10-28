//! The Status Bar: the Model ID in force, the git branch and its diff.
//!
//! [`StatusBarProps`] carries the model and git state; [`StatusBarView`] builds the line when the
//! props change and draws it.

use crate::identity::Same;
use crate::ui::component::View;
use crate::ui::realm::types::{GitSnapshot, status_bar_line};
use crate::ui::theme::UiTheme;
use ratatui::{Frame, layout::Rect, text::Line, widgets::Paragraph};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusBarProps {
    /// The Model ID shown: a pending selection wins over the Session's model (see
    /// `Model::status_model`).
    pub model: String,
    pub git: Option<GitSnapshot>,
    pub theme: UiTheme,
}

impl Same for StatusBarProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Default)]
pub(crate) struct StatusBarView {
    line: Line<'static>,
    style: ratatui::style::Style,
}

impl View for StatusBarView {
    type Props = StatusBarProps;

    fn update(&mut self, props: &StatusBarProps) {
        self.line = status_bar_line(&props.model, props.git.as_ref(), &props.theme);
        self.style = props.theme.secondary;
    }

    fn render(&mut self, area: Rect, frame: &mut Frame) {
        frame.render_widget(Paragraph::new(self.line.clone()).style(self.style), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::component::Component;
    use crate::ui::realm::types::DiffStat;
    use ratatui::{Terminal, backend::TestBackend};

    fn props(model: &str, git: Option<GitSnapshot>) -> StatusBarProps {
        StatusBarProps {
            model: model.into(),
            git,
            theme: UiTheme::default(),
        }
    }

    fn branch(diff: Option<(u32, u32)>) -> GitSnapshot {
        GitSnapshot::Branch {
            name: "main".into(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }

    fn row(props: StatusBarProps) -> String {
        let mut component = Component::new(StatusBarView::default());
        component.set_props(props);
        let mut terminal = Terminal::new(TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| component.draw(frame.area(), frame))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..40)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn the_row_shows_the_model_and_git() {
        let cases = [
            (props("gpt-5", None), "gpt-5"),
            (props("gpt-5", Some(GitSnapshot::NoBranch)), "gpt-5"),
            (props("gpt-5", Some(branch(None))), "gpt-5  ⎇ main"),
            (
                props("gpt-5", Some(branch(Some((3, 1))))),
                "gpt-5  ⎇ main  (+3,-1)",
            ),
            (props("bad\u{1b}[31mred", None), "badred"),
        ];
        for (props, text) in cases {
            assert_eq!(row(props.clone()), text, "{props:?}");
        }
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props("gpt-5", None);
        assert!(base.same(&props("gpt-5", None)));
        assert!(!base.same(&props("gpt-6", None)));
        assert!(!base.same(&props("gpt-5", Some(GitSnapshot::NoBranch))));
        let mut themed = base.clone();
        themed.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
