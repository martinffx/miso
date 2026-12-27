//! The Activity Row: one line saying what the UI is busy with, or why it stopped.
//!
//! [`ActivityProps`] carries the turn and the UI state that shapes the line and turns it into text;
//! the Activity Component selects the props and caches the text.

use crate::identity::same_by_eq;
use crate::ui::components::text::SafeText;
use crate::ui::components::theme::UiTheme;
use crate::ui::components::thinking_indicator::{Working, live_activity_status};
use crate::ui::store::turn::TurnSummary;
use ratatui::style::Style;

/// What the UI is busy with, derived from the turn and any pending submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Awaiting,
    Streaming,
    Interrupted,
    Error,
    Notice,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivityProps {
    /// The turn as derived (see `store::turn::shown_turn`).
    pub turn: TurnSummary,
    /// Ctrl-C was pressed and the Session has not caught up. It wins over a derived turn, so a
    /// delta the Agent publishes while it drains the cancelled stream does not bring the spinner back.
    pub interrupted: bool,
    pub disconnected: bool,
    /// A user turn is still reading its referenced files.
    pub materializing: bool,
    /// A submission was sent and the Agent has not answered.
    pub awaiting: bool,
    /// A prompt waits on the user's answer, so the Agent is not working.
    pub prompting: bool,
    /// The animation phase while a spinner shows, otherwise 0, so phase changes do not change the props
    /// of a row that does not animate.
    pub phase: usize,
    /// What the working row says beyond the spinner; set only while the spinner shows, like `phase`.
    pub working: Option<Working>,
}

impl ActivityProps {
    pub(crate) fn new(
        turn: TurnSummary,
        interrupted: bool,
        disconnected: bool,
        materializing: bool,
        awaiting: bool,
        prompting: bool,
        phase: usize,
    ) -> Self {
        let mut props = Self {
            interrupted: interrupted || turn == TurnSummary::Interrupted,
            turn,
            disconnected,
            materializing,
            awaiting,
            prompting,
            phase: 0,
            working: None,
        };
        if props.spinner_shows() {
            props.phase = phase;
        }
        props
    }

    /// These props with the working row's figures, which a row that shows no spinner does not keep.
    pub(crate) fn with_working(mut self, working: Working) -> Self {
        if self.spinner_shows() {
            self.working = Some(working);
        }
        self
    }

    /// A pending submission counts as busy until the Agent answers, but an interruption or error
    /// is shown over it. Tools running and the next call starting count as working too, unless a
    /// prompt waits on the user.
    pub(crate) fn activity(&self) -> Activity {
        match &self.turn {
            _ if self.interrupted => Activity::Interrupted,
            TurnSummary::Interrupted => Activity::Interrupted,
            TurnSummary::Error(_) => Activity::Error,
            TurnSummary::Notice(_) => Activity::Notice,
            _ if self.awaiting => Activity::Awaiting,
            TurnSummary::Streaming => Activity::Streaming,
            TurnSummary::AwaitingToolResponse if self.prompting => Activity::Idle,
            TurnSummary::AwaitingToolResponse => Activity::Streaming,
            TurnSummary::Idle => Activity::Idle,
        }
    }

    /// Whether the row takes a line of the layout.
    pub(crate) fn visible(&self) -> bool {
        matches!(
            self.activity(),
            Activity::Interrupted | Activity::Error | Activity::Notice
        ) || (!self.disconnected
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
            Activity::Awaiting | Activity::Streaming => {
                live_activity_status(self.phase, self.working.as_ref())
            }
            Activity::Interrupted | Activity::Error | Activity::Notice | Activity::Idle => {
                self.exception_text()
            }
        }
    }

    fn exception_text(&self) -> String {
        match (self.activity(), &self.turn) {
            (Activity::Interrupted, _) => "interrupted".to_string(),
            (Activity::Error, TurnSummary::Error(err)) => {
                format!("error: {}", SafeText::from_raw(err).as_str())
            }
            (Activity::Notice, TurnSummary::Notice(notice)) => {
                SafeText::from_raw(notice).into_string()
            }
            _ => String::new(),
        }
    }

    /// The row's style: the error colour while it shows an error, else the default style.
    pub(crate) fn style(&self, theme: &UiTheme) -> Style {
        let reading_files = !self.disconnected && self.materializing;
        if !reading_files && self.activity() == Activity::Error {
            theme.error_accent
        } else {
            Style::default()
        }
    }
}

same_by_eq!(ActivityProps);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Same;
    use crate::ui::components::thinking_indicator::TurnProgress;

    fn props(turn: TurnSummary) -> ActivityProps {
        ActivityProps::new(turn, false, false, false, false, false, 0)
    }

    /// The row's text: what the component draws.
    fn row(props: ActivityProps) -> String {
        SafeText::from_raw(&props.text()).into_string()
    }

    fn streaming(tick: usize) -> ActivityProps {
        ActivityProps::new(
            TurnSummary::Streaming,
            false,
            false,
            false,
            false,
            false,
            tick,
        )
    }

    #[test]
    fn the_row_says_what_the_turn_is_doing() {
        let cases = [
            (props(TurnSummary::Idle), "", false),
            (streaming(0), "⠋ working...", true),
            (streaming(1), "⠙ working...", true),
            // Tools running and the next call starting are work, unless a prompt waits on the user.
            (
                props(TurnSummary::AwaitingToolResponse),
                "⠋ working...",
                true,
            ),
            (
                ActivityProps::new(
                    TurnSummary::AwaitingToolResponse,
                    false,
                    false,
                    false,
                    false,
                    true,
                    0,
                ),
                "",
                false,
            ),
            (
                props(TurnSummary::Error("boom".into())),
                "error: boom",
                true,
            ),
            (props(TurnSummary::Interrupted), "interrupted", true),
            (
                ActivityProps::new(TurnSummary::Idle, false, false, true, false, false, 0),
                "Reading files...",
                true,
            ),
            // Preparation that continues after a Provider error still reads files.
            (
                ActivityProps::new(
                    TurnSummary::Error("provider".into()),
                    false,
                    false,
                    true,
                    false,
                    false,
                    0,
                ),
                "Reading files...",
                true,
            ),
            (
                ActivityProps::new(TurnSummary::Idle, false, false, false, true, false, 0),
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
            false,
            0,
        );
        assert_eq!(row(error.clone()), "error: gone");
        assert!(error.visible());
        let streaming =
            ActivityProps::new(TurnSummary::Streaming, false, true, true, false, false, 0);
        assert_eq!(row(streaming.clone()), "");
        assert!(!streaming.visible());
    }

    #[test]
    fn an_interrupt_wins_over_a_derived_turn() {
        let held = ActivityProps::new(TurnSummary::Streaming, true, false, false, false, false, 0);
        assert_eq!(row(held.clone()), "interrupted");
        assert!(held.visible());
        assert!(!held.same(&streaming(0)));
    }

    #[test]
    fn only_a_showing_spinner_depends_on_the_tick() {
        assert!(!streaming(0).same(&streaming(1)));
        let idle =
            |tick| ActivityProps::new(TurnSummary::Idle, false, false, false, false, false, tick);
        assert!(idle(0).same(&idle(7)));
        let reading = |tick| {
            ActivityProps::new(
                TurnSummary::Streaming,
                false,
                false,
                true,
                false,
                false,
                tick,
            )
        };
        assert!(reading(0).same(&reading(7)));
    }

    fn working(verb: Option<&str>, progress: Option<(u64, u64)>) -> Working {
        Working {
            verb: verb.map(Into::into),
            progress: progress.map(|(elapsed_secs, output_tokens)| TurnProgress {
                elapsed_secs,
                output_tokens,
            }),
        }
    }

    #[test]
    fn the_working_row_says_the_verb_the_elapsed_time_and_the_tokens() {
        let cases = [
            (working(Some("Fermenting"), None), "⠋ Fermenting…"),
            (working(None, None), "⠋ working..."),
            (working(None, Some((0, 0))), "⠋ working..."),
            (working(Some("Fermenting"), Some((0, 0))), "⠋ Fermenting…"),
            (
                working(None, Some((0, 5))),
                "⠋ working... (0s · ↓ 5 tokens)",
            ),
            (
                working(Some("Fermenting"), Some((16, 0))),
                "⠋ Fermenting… (16s)",
            ),
            (working(None, Some((16, 0))), "⠋ working... (16s)"),
            (
                working(Some("Fermenting"), Some((16, 886))),
                "⠋ Fermenting… (16s · ↓ 886 tokens)",
            ),
            (
                working(None, Some((65, 12))),
                "⠋ working... (1m 05s · ↓ 12 tokens)",
            ),
            (
                working(None, Some((65, 1_234))),
                "⠋ working... (1m 05s · ↓ 1.2k tokens)",
            ),
            (working(None, Some((3_720, 0))), "⠋ working... (1h 02m)"),
            (
                working(None, Some((3_720, 5))),
                "⠋ working... (1h 02m · ↓ 5 tokens)",
            ),
            (working(None, Some((59, 0))), "⠋ working... (59s)"),
            (working(None, Some((60, 0))), "⠋ working... (1m 00s)"),
            (working(None, Some((3_599, 0))), "⠋ working... (59m 59s)"),
            (working(None, Some((3_600, 0))), "⠋ working... (1h 00m)"),
        ];
        for (working, text) in cases {
            let props = streaming(0).with_working(working);
            assert_eq!(row(props.clone()), text, "{props:?}");
        }
    }

    #[test]
    fn a_row_that_shows_no_spinner_keeps_no_working() {
        let figures = working(Some("Fermenting"), Some((16, 886)));
        let idle = props(TurnSummary::Idle).with_working(figures.clone());
        assert_eq!(idle.working, None);
        let reading =
            ActivityProps::new(TurnSummary::Streaming, false, false, true, false, false, 0)
                .with_working(figures.clone());
        assert_eq!(reading.working, None);
        assert!(idle.same(&props(TurnSummary::Idle)));
        assert!(!streaming(0).with_working(figures).same(&streaming(0)));
    }

    #[test]
    fn equal_props_are_the_same_and_any_prop_change_is_a_change() {
        let with = |interrupted, disconnected, materializing, awaiting| {
            ActivityProps::new(
                TurnSummary::Idle,
                interrupted,
                disconnected,
                materializing,
                awaiting,
                false,
                0,
            )
        };
        let base = with(false, false, false, false);
        assert!(base.same(&props(TurnSummary::Idle)));
        assert!(!base.same(&props(TurnSummary::AwaitingToolResponse)));
        assert!(!base.same(&with(true, false, false, false)));
        assert!(!base.same(&with(false, true, false, false)));
        assert!(!base.same(&with(false, false, true, false)));
        assert!(!base.same(&with(false, false, false, true)));
    }

    #[test]
    fn error_text_is_sanitized() {
        assert_eq!(
            row(props(TurnSummary::Error("bad\u{1b}[31mred".into()))),
            "error: badred"
        );
    }

    #[test]
    fn an_info_notice_shows_its_text_without_the_error_colour() {
        let theme = crate::ui::components::theme::default_theme();
        let notice = props(TurnSummary::Notice("Restarted on miso 0.10.4".into()));
        assert_eq!(row(notice.clone()), "Restarted on miso 0.10.4");
        assert!(notice.visible());
        assert_eq!(notice.style(&theme), Style::default());
    }

    #[test]
    fn only_an_error_row_uses_the_error_colour() {
        let theme = crate::ui::components::theme::default_theme();
        assert_eq!(
            props(TurnSummary::Error("boom".into())).style(&theme),
            theme.error_accent
        );
        for quiet in [
            props(TurnSummary::Idle),
            props(TurnSummary::Interrupted),
            props(TurnSummary::Notice("done".into())),
            streaming(0),
        ] {
            assert_eq!(quiet.style(&theme), Style::default(), "{quiet:?}");
        }
        // File preparation still reads files after a Provider error, so it is not an error row.
        let reading = ActivityProps::new(
            TurnSummary::Error("provider".into()),
            false,
            false,
            true,
            false,
            false,
            0,
        );
        assert_eq!(reading.style(&theme), Style::default());
    }
}
