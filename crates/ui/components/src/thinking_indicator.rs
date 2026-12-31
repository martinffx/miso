use super::footer::format_tokens;
use chrono::{DateTime, Utc};
use miso_core::turn::CurrentRun;
use miso_core::types::Session;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The Activity Row's braille spinner while the turn works.
pub(crate) const ACTIVITY_SPINNER_FRAMES: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// A dot that pulses on and off while the model thinks, so thinking reads apart from working.
pub(crate) const THINKING_PULSE_FRAMES: [&str; 4] = ["⏺", "⏺", " ", " "];

pub(crate) fn activity_spinner_frame(tick: usize) -> &'static str {
    ACTIVITY_SPINNER_FRAMES[tick % ACTIVITY_SPINNER_FRAMES.len()]
}

pub(crate) fn thinking_pulse_frame(tick: usize) -> &'static str {
    THINKING_PULSE_FRAMES[tick % THINKING_PULSE_FRAMES.len()]
}

/// What the Activity Row says about a working turn beyond the spinner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Working {
    /// The Spinner Verb, without its ellipsis; `None` reads `working...`.
    pub verb: Option<Arc<str>>,
    /// The Current Run's figures; `None` before the Agent has a turn for the submission.
    pub progress: Option<TurnProgress>,
    /// The work was cut off and continued, and has made no progress since.
    pub continued: bool,
}

/// How far the Current Run has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnProgress {
    pub elapsed_secs: u64,
    pub output_tokens: u64,
}

impl TurnProgress {
    /// How far `run`, the Current Run of `session`, has got at `now`: whole seconds since it
    /// began (a clock that ran backwards reads as none yet) and the output tokens of its open
    /// Assistant Turn.
    pub fn of(now: DateTime<Utc>, session: &Session, run: CurrentRun) -> Self {
        let output_tokens = run
            .assistant
            .and_then(|assistant| session.live().turn_output().tokens_for(assistant))
            .unwrap_or(0);
        Self {
            elapsed_secs: u64::try_from((now - run.started_at).num_seconds()).unwrap_or(0),
            output_tokens,
        }
    }
}

/// The working row: `⠋ Fermenting… (16s · ↓ 886 tokens)`, or `⠋ working... (16s)` without a verb.
/// No parenthesis without progress, nor while the run is under a second old with no tokens; the
/// token part is left out at 0. A continued run says so last, so a narrow row cuts that first.
pub(crate) fn live_activity_status(tick: usize, working: Option<&Working>) -> String {
    let spinner = activity_spinner_frame(tick);
    let mut text = match working.and_then(|working| working.verb.as_deref()) {
        Some(verb) => format!("{spinner} {verb}\u{2026}"),
        None => format!("{spinner} working..."),
    };
    if let Some(progress) = working.and_then(|working| working.progress)
        && (progress.elapsed_secs > 0 || progress.output_tokens > 0)
    {
        text.push_str(&format!(" ({}", format_duration(progress.elapsed_secs)));
        if progress.output_tokens > 0 {
            text.push_str(&format!(
                " \u{b7} \u{2193} {} tokens",
                format_tokens(progress.output_tokens)
            ));
        }
        text.push(')');
    }
    if working.is_some_and(|working| working.continued) {
        text.push_str(" \u{b7} Continued after a restart");
    }
    text
}

/// Whole seconds as `16s`, `1m 05s` or `1h 02m`.
pub(crate) fn format_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

pub(crate) fn running_thinking_title(text: &str, tick: usize) -> String {
    format!("{} Thought: {}", thinking_pulse_frame(tick), text)
}

pub(crate) fn running_thinking_placeholder_title(tick: usize) -> String {
    format!("{} thinking...", thinking_pulse_frame(tick))
}

pub(crate) fn completed_thinking_title(
    text: &str,
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
) -> String {
    let mut title = format!("+ Thought: {}", text);
    if let (Some(start), Some(end)) = (started_at, ended_at)
        && let Ok(elapsed) = end.duration_since(start)
    {
        title.push_str(&format!(" · {}", format_elapsed(elapsed)));
    }
    title
}

fn format_elapsed(duration: Duration) -> String {
    format!("{:.1}s", duration.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn activity_spinner_cycles_through_braille_frames() {
        assert_eq!(activity_spinner_frame(0), "⠋");
        assert_eq!(activity_spinner_frame(9), "⠏");
        assert_eq!(activity_spinner_frame(10), "⠋");
        assert_eq!(activity_spinner_frame(25), "⠴");
    }

    #[test]
    fn thinking_pulse_turns_the_dot_on_then_off() {
        assert_eq!(thinking_pulse_frame(0), "⏺");
        assert_eq!(thinking_pulse_frame(1), "⏺");
        assert_eq!(thinking_pulse_frame(2), " ");
        assert_eq!(thinking_pulse_frame(4), "⏺");
    }

    #[test]
    fn live_activity_status_uses_spinner_and_lowercase_label() {
        assert_eq!(live_activity_status(0, None), "⠋ working...");
        assert_eq!(live_activity_status(5, None), "⠴ working...");
    }

    #[test]
    fn running_thinking_title_pulses_a_dot_with_the_thought_label() {
        assert_eq!(
            running_thinking_title("Determining the next steps", 0),
            "⏺ Thought: Determining the next steps"
        );
        assert_eq!(
            running_thinking_title("Determining the next steps", 2),
            "  Thought: Determining the next steps"
        );
    }

    #[test]
    fn running_thinking_placeholder_title_pulses_a_dot_with_a_lowercase_label() {
        assert_eq!(running_thinking_placeholder_title(0), "⏺ thinking...");
        assert_eq!(running_thinking_placeholder_title(2), "  thinking...");
    }

    #[test]
    fn completed_thinking_title_uses_plus_marker_and_text() {
        assert_eq!(
            completed_thinking_title("Determining the next steps", None, None),
            "+ Thought: Determining the next steps"
        );
    }

    #[test]
    fn completed_thinking_title_appends_elapsed_duration() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let end = start + Duration::from_millis(3300);

        assert_eq!(
            completed_thinking_title("Determining the next steps", Some(start), Some(end)),
            "+ Thought: Determining the next steps · 3.3s"
        );
    }

    #[test]
    fn completed_thinking_title_omits_duration_when_timestamps_missing() {
        let start = SystemTime::UNIX_EPOCH;

        assert_eq!(
            completed_thinking_title("No end time", Some(start), None),
            "+ Thought: No end time"
        );
        assert_eq!(
            completed_thinking_title("No start time", None, Some(start)),
            "+ Thought: No start time"
        );
    }

    #[test]
    fn format_elapsed_shows_tenths_of_a_second() {
        assert_eq!(format_elapsed(Duration::from_millis(0)), "0.0s");
        assert_eq!(format_elapsed(Duration::from_millis(3300)), "3.3s");
        assert_eq!(format_elapsed(Duration::from_secs(90)), "90.0s");
    }
}
