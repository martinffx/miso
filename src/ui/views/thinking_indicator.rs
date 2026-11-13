use std::time::{Duration, SystemTime};

pub(crate) const THINKING_SPINNER_FRAMES: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub(crate) fn thinking_spinner_frame(tick: usize) -> &'static str {
    THINKING_SPINNER_FRAMES[tick % THINKING_SPINNER_FRAMES.len()]
}

pub(crate) fn live_activity_status(tick: usize) -> String {
    format!("{} working...", thinking_spinner_frame(tick))
}

pub(crate) fn running_thinking_title(text: &str, tick: usize) -> String {
    format!("{} Thought: {}", thinking_spinner_frame(tick), text)
}

pub(crate) fn running_thinking_placeholder_title(tick: usize) -> String {
    format!("{} thinking...", thinking_spinner_frame(tick))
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
    fn spinner_frame_cycles_through_braille_frames() {
        assert_eq!(thinking_spinner_frame(0), "⠋");
        assert_eq!(thinking_spinner_frame(9), "⠏");
        assert_eq!(thinking_spinner_frame(10), "⠋");
        assert_eq!(thinking_spinner_frame(25), "⠴");
    }

    #[test]
    fn live_activity_status_uses_spinner_and_lowercase_label() {
        assert_eq!(live_activity_status(0), "⠋ working...");
        assert_eq!(live_activity_status(5), "⠴ working...");
    }

    #[test]
    fn running_thinking_title_uses_braille_spinner_and_thought_label() {
        assert_eq!(
            running_thinking_title("Determining the next steps", 0),
            "⠋ Thought: Determining the next steps"
        );
        assert_eq!(
            running_thinking_title("Determining the next steps", 5),
            "⠴ Thought: Determining the next steps"
        );
    }

    #[test]
    fn running_thinking_placeholder_title_uses_braille_spinner_and_lowercase_label() {
        assert_eq!(running_thinking_placeholder_title(0), "⠋ thinking...");
        assert_eq!(running_thinking_placeholder_title(5), "⠴ thinking...");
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
