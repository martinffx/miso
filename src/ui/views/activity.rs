//! The Activity Row: one line saying what the UI is busy with, or why it stopped.
//!
//! [`ActivityProps`] carries the turn and the UI state that shapes the line; [`ActivityView`] turns
//! it into text when the props change and draws it.

use crate::identity::Same;
use crate::ui::component::View;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::thinking_indicator::live_activity_status;
use crate::ui::realm::types::TurnSummary;
use ratatui::{Frame, layout::Rect, widgets::Paragraph};

/// What the UI is busy with, derived from the turn and any pending submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Awaiting,
    Streaming,
    AwaitingToolResponse,
    Interrupted,
    Error,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityProps {
    /// The turn as the Model derived it (see `Model::derive_turn`).
    pub turn: TurnSummary,
    /// Ctrl-C was pressed and the Session has not caught up. It wins over a derived turn, so a
    /// delta the Agent publishes while it drains the cancelled stream does not bring the spinner back.
    pub interrupted: bool,
    pub disconnected: bool,
    /// A user turn is still reading its referenced files.
    pub materializing: bool,
    /// A submission was sent and the Agent has not answered.
    pub awaiting: bool,
    /// The animation tick while a spinner shows, otherwise 0, so ticks do not change the props
    /// of a row that does not animate.
    pub status_tick: usize,
}

impl ActivityProps {
    pub(crate) fn new(
        turn: TurnSummary,
        interrupted: bool,
        disconnected: bool,
        materializing: bool,
        awaiting: bool,
        status_tick: usize,
    ) -> Self {
        let mut props = Self {
            interrupted: interrupted || turn == TurnSummary::Interrupted,
            turn,
            disconnected,
            materializing,
            awaiting,
            status_tick: 0,
        };
        if props.spinner_shows() {
            props.status_tick = status_tick;
        }
        props
    }

    /// A pending submission counts as busy until the Agent answers, but an interruption or error
    /// is shown over it.
    pub(crate) fn activity(&self) -> Activity {
        match &self.turn {
            _ if self.interrupted => Activity::Interrupted,
            TurnSummary::Interrupted => Activity::Interrupted,
            TurnSummary::Error(_) => Activity::Error,
            _ if self.awaiting => Activity::Awaiting,
            TurnSummary::Streaming => Activity::Streaming,
            TurnSummary::AwaitingToolResponse => Activity::AwaitingToolResponse,
            TurnSummary::Idle => Activity::Idle,
        }
    }

    /// Whether the row takes a line of the layout.
    pub(crate) fn visible(&self) -> bool {
        matches!(self.activity(), Activity::Interrupted | Activity::Error)
            || (!self.disconnected
                && (self.materializing
                    || matches!(self.activity(), Activity::Awaiting | Activity::Streaming)))
    }

    fn spinner_shows(&self) -> bool {
        !self.disconnected
            && !self.materializing
            && matches!(self.activity(), Activity::Awaiting | Activity::Streaming)
    }

    pub(crate) fn text(&self) -> String {
        if !self.disconnected && self.materializing {
            return "Reading files...".into();
        }
        match self.activity() {
            _ if self.disconnected => self.exception_text(),
            Activity::Awaiting | Activity::Streaming => live_activity_status(self.status_tick),
            Activity::AwaitingToolResponse => "awaiting tool response".to_string(),
            Activity::Interrupted | Activity::Error | Activity::Idle => self.exception_text(),
        }
    }

    fn exception_text(&self) -> String {
        match (self.activity(), &self.turn) {
            (Activity::Interrupted, _) => "interrupted".to_string(),
            (Activity::Error, TurnSummary::Error(err)) => {
                format!("error: {}", SafeText::from_raw(err).as_str())
            }
            _ => String::new(),
        }
    }
}

impl Same for ActivityProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Default)]
pub(crate) struct ActivityView {
    text: String,
}

impl View for ActivityView {
    type Props = ActivityProps;

    fn update(&mut self, props: &ActivityProps) {
        self.text = SafeText::from_raw(&props.text()).into_string();
    }

    fn render(&mut self, area: Rect, frame: &mut Frame) {
        frame.render_widget(Paragraph::new(self.text.as_str()), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::component::Component;
    use ratatui::{Terminal, backend::TestBackend};

    fn props(turn: TurnSummary) -> ActivityProps {
        ActivityProps::new(turn, false, false, false, false, 0)
    }

    fn row(props: ActivityProps) -> String {
        let mut component = Component::new(ActivityView::default());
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

    fn streaming(tick: usize) -> ActivityProps {
        ActivityProps::new(TurnSummary::Streaming, false, false, false, false, tick)
    }

    #[test]
    fn the_row_says_what_the_turn_is_doing() {
        let cases = [
            (props(TurnSummary::Idle), "", false),
            (streaming(0), "⠋ working...", true),
            (streaming(1), "⠙ working...", true),
            (
                props(TurnSummary::AwaitingToolResponse),
                "awaiting tool response",
                false,
            ),
            (
                props(TurnSummary::Error("boom".into())),
                "error: boom",
                true,
            ),
            (props(TurnSummary::Interrupted), "interrupted", true),
            (
                ActivityProps::new(TurnSummary::Idle, false, false, true, false, 0),
                "Reading files...",
                true,
            ),
            (
                ActivityProps::new(TurnSummary::Idle, false, false, false, true, 0),
                "⠋ working...",
                true,
            ),
        ];
        for (props, text, visible) in cases {
            assert_eq!(row(props.clone()), text, "{props:?}");
            assert_eq!(props.visible(), visible, "{props:?}");
        }
    }

    #[test]
    fn a_disconnected_agent_shows_only_its_error() {
        let error = ActivityProps::new(
            TurnSummary::Error("gone".into()),
            false,
            true,
            false,
            false,
            0,
        );
        assert_eq!(row(error.clone()), "error: gone");
        assert!(error.visible());
        let streaming = ActivityProps::new(TurnSummary::Streaming, false, true, true, false, 0);
        assert_eq!(row(streaming.clone()), "");
        assert!(!streaming.visible());
    }

    #[test]
    fn an_interrupt_wins_over_a_derived_turn() {
        let held = ActivityProps::new(TurnSummary::Streaming, true, false, false, false, 0);
        assert_eq!(row(held.clone()), "interrupted");
        assert!(held.visible());
        assert!(!held.same(&streaming(0)));
    }

    #[test]
    fn only_a_showing_spinner_depends_on_the_tick() {
        assert!(!streaming(0).same(&streaming(1)));
        let idle = |tick| ActivityProps::new(TurnSummary::Idle, false, false, false, false, tick);
        assert!(idle(0).same(&idle(7)));
        let reading =
            |tick| ActivityProps::new(TurnSummary::Streaming, false, false, true, false, tick);
        assert!(reading(0).same(&reading(7)));
    }

    #[test]
    fn error_text_is_sanitized() {
        assert_eq!(
            row(props(TurnSummary::Error("bad\u{1b}[31mred".into()))),
            "error: badred"
        );
    }
}
