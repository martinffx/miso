//! What changed since the plan was last drawn: the rows that get a bar in the gutter.

use ratatui::text::Line;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use std::time::{Duration, Instant};

/// The longest a comparison may hold up a frame.
const DIFF_TIMEOUT: Duration = Duration::from_millis(100);

/// The plan this terminal last drew. It outlives the request and the review.
pub(super) struct LastSeen {
    path: String,
    markdown: String,
    /// The text drawn before this one, which its changes are marked against.
    before: Option<String>,
}

impl LastSeen {
    /// Notes that `markdown` at `path` is drawn and returns the text to compare it with: the one
    /// drawn before it, at the same path. Drawing a text again keeps what it was compared with.
    pub(super) fn draw<'a>(
        last: &'a mut Option<Self>,
        path: &str,
        markdown: &str,
    ) -> Option<&'a str> {
        let seen = match last.take() {
            Some(mut seen) if seen.path == path => {
                if seen.markdown != markdown {
                    seen.before = Some(std::mem::replace(&mut seen.markdown, markdown.to_owned()));
                }
                seen
            }
            _ => Self {
                path: path.to_owned(),
                markdown: markdown.to_owned(),
                before: None,
            },
        };
        last.insert(seen).before.as_deref()
    }
}

/// Which of the rows `now` are new or changed since `before`, by their text. Past `deadline`
/// the comparison gives up matching, which marks more rows, never fewer.
pub(super) fn changed(before: &[Line], now: &[Line], deadline: Instant) -> Vec<bool> {
    let text = |rows: &[Line]| rows.iter().map(Line::to_string).collect::<Vec<_>>();
    let (before, now) = (text(before), text(now));
    let mut marked = vec![false; now.len()];
    for op in capture_diff_slices_deadline(Algorithm::Myers, &before, &now, Some(deadline)) {
        if op.tag() != DiffTag::Equal {
            marked[op.new_range()].fill(true);
        }
    }
    marked
}

/// The deadline of a comparison that starts now.
pub(super) fn deadline() -> Instant {
    Instant::now() + DIFF_TIMEOUT
}
