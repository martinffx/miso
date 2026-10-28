//! The Mode Line: the active mode, or the Exit Confirmation prompt while it is armed.
//!
//! [`ModeLineProps`] carries the mode and whether the exit confirmation is armed;
//! [`ModeLineView`] builds the line when the props change and draws it.

use crate::identity::Same;
use crate::ui::component::View;
use crate::ui::realm::types::mode_line_armed;
use crate::ui::theme::UiTheme;
use ratatui::{Frame, layout::Rect, text::Line, widgets::Paragraph};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModeLineProps {
    pub mode: String,
    /// The Exit Confirmation window is open at the time of the frame.
    pub exit_armed: bool,
    pub theme: UiTheme,
}

impl Same for ModeLineProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Default)]
pub(crate) struct ModeLineView {
    line: Line<'static>,
    style: ratatui::style::Style,
}

impl View for ModeLineView {
    type Props = ModeLineProps;

    fn update(&mut self, props: &ModeLineProps) {
        self.line = mode_line_armed(&props.mode, props.exit_armed, &props.theme);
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
    use ratatui::{Terminal, backend::TestBackend};

    fn props(mode: &str, exit_armed: bool) -> ModeLineProps {
        ModeLineProps {
            mode: mode.into(),
            exit_armed,
            theme: UiTheme::default(),
        }
    }

    fn row(props: ModeLineProps) -> String {
        let mut component = Component::new(ModeLineView::default());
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
    fn the_row_shows_the_mode_or_the_exit_prompt() {
        let cases = [
            (props("code", false), "code mode (shift+tab to cycle)"),
            (props("plan", false), "plan mode (shift+tab to cycle)"),
            (props("code", true), "Press Ctrl-C again to exit"),
            (
                props("bad\u{1b}[31mmode", false),
                "badmode mode (shift+tab to cycle)",
            ),
        ];
        for (props, text) in cases {
            assert_eq!(row(props.clone()), text, "{props:?}");
        }
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props("code", false);
        assert!(base.same(&props("code", false)));
        assert!(!base.same(&props("plan", false)));
        assert!(!base.same(&props("code", true)));
        let mut themed = base.clone();
        themed.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&themed));
    }
}
