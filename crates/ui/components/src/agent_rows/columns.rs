//! The agent list's columns: a marker, the name, the latest activity, then the elapsed time and
//! output tokens, right-aligned. Every row in a list shares its column widths, so they line up.
//!
//! The activity gives way first. Under pressure the tokens go, then the elapsed time, and the
//! name is cut last, to a third of the width. Text is cut by display width, never by chars.

use crate::agent_header::OutcomeKind;
use crate::footer::format_tokens;
use crate::projection::truncate_to_display_width;
use crate::text::width as width_of;
use crate::theme::UiTheme;
use crate::thinking_indicator::{TurnProgress, format_duration};
use ratatui::{
    style::Style,
    text::{Line, Span},
};

/// The marker and its space.
const MARKER_WIDTH: usize = 2;
/// The space between columns.
const GAP: usize = 2;
/// The name cells the right-hand columns leave before they are dropped.
const NAME_MIN: usize = 4;

/// The activity column: what the agent is doing, or how a stopped Subagent ended. A failure's
/// reason is cut like any activity; its outcome word is kept.
pub(super) enum Activity {
    Latest(String),
    Ended(OutcomeKind),
}

impl Activity {
    fn cut(&self, width: usize) -> String {
        match self {
            Self::Latest(text) => truncate_to_display_width(text, width),
            Self::Ended(outcome) => truncate_to_display_width(&outcome.ended(width), width),
        }
    }
}

/// What marks a row: the Viewed Agent `●`, the others `○`, and `❯` on the highlighted row while the
/// Agent List has the keys.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Other,
    Viewed,
    Cursor,
}

impl Mark {
    fn glyph(self) -> &'static str {
        match self {
            Self::Other => "○ ",
            Self::Viewed => "● ",
            Self::Cursor => "❯ ",
        }
    }
}

/// What one row says, before it is fitted to a width.
pub(super) struct Entry {
    pub mark: Mark,
    pub marker_style: Style,
    pub name: String,
    pub name_style: Style,
    /// An outcome is kept over the name when the row is narrow.
    pub activity: Activity,
    pub progress: Option<TurnProgress>,
}

/// `text` cut to `width` cells and padded with spaces to exactly that many.
fn padded(text: &str, width: usize) -> String {
    let text = truncate_to_display_width(text, width);
    let pad = width.saturating_sub(width_of(&text));
    format!("{text}{}", " ".repeat(pad))
}

fn elapsed_cell(progress: Option<TurnProgress>) -> String {
    progress.map_or_else(String::new, |p| format_duration(p.elapsed_secs))
}

fn tokens_cell(progress: Option<TurnProgress>) -> String {
    progress
        .filter(|p| p.output_tokens > 0)
        .map_or_else(String::new, |p| {
            format!("\u{2193} {}", format_tokens(p.output_tokens))
        })
}

/// The width of the right-hand columns: elapsed time and tokens, with a space between.
fn right_width(elapsed: usize, tokens: usize) -> usize {
    elapsed + tokens + usize::from(elapsed > 0 && tokens > 0)
}

/// One line per entry, each exactly `width` cells wide or less.
pub(super) fn fit(entries: &[Entry], width: usize, theme: &UiTheme) -> Vec<Line<'static>> {
    let longest = |cell: fn(Option<TurnProgress>) -> String| {
        entries
            .iter()
            .map(|entry| width_of(&cell(entry.progress)))
            .max()
            .unwrap_or(0)
    };
    let (mut elapsed_w, mut tokens_w) = (longest(elapsed_cell), longest(tokens_cell));
    let outcome_w = entries
        .iter()
        .filter_map(|entry| match &entry.activity {
            Activity::Ended(outcome) => Some(width_of(outcome.label())),
            Activity::Latest(_) => None,
        })
        .max()
        .unwrap_or(0);
    // The name keeps a few cells, beside any outcome, which is kept whole: the tokens go first,
    // then the elapsed time.
    let left_w = MARKER_WIDTH + NAME_MIN + if outcome_w > 0 { GAP + outcome_w } else { 0 };
    while elapsed_w + tokens_w > 0 && left_w + GAP + right_width(elapsed_w, tokens_w) > width {
        if tokens_w > 0 {
            tokens_w = 0;
        } else {
            elapsed_w = 0;
        }
    }
    let right_w = right_width(elapsed_w, tokens_w);
    let right_gap = if right_w > 0 { GAP } else { 0 };
    let room = width.saturating_sub(MARKER_WIDTH + right_w + right_gap);
    let name_w = entries
        .iter()
        .map(|entry| width_of(&entry.name))
        .max()
        .unwrap_or(0)
        .min((width / 3).max(1))
        .min(
            room.saturating_sub(if outcome_w > 0 { GAP + outcome_w } else { 0 })
                .max(1),
        )
        .min(room);
    let activity_w = room.saturating_sub(name_w + GAP);
    entries
        .iter()
        .map(|entry| {
            let marker = truncate_to_display_width(entry.mark.glyph(), width);
            // A stopped row too narrow for a name beside its outcome keeps the mark with the
            // outcome whole, or when even that does not fit, the outcome alone.
            if let Activity::Ended(outcome) = &entry.activity
                && width < MARKER_WIDTH + 1 + GAP + width_of(outcome.label())
            {
                let outcome = outcome.label();
                if width >= MARKER_WIDTH + width_of(outcome) {
                    return Line::from(vec![
                        Span::styled(marker, entry.marker_style),
                        Span::styled(outcome.to_string(), theme.muted),
                    ]);
                }
                let outcome = truncate_to_display_width(outcome, width);
                return Line::from(Span::styled(outcome, theme.muted));
            }
            let mut spans = vec![
                Span::styled(marker, entry.marker_style),
                Span::styled(padded(&entry.name, name_w), entry.name_style),
            ];
            let mut rest = String::new();
            let activity = entry.activity.cut(activity_w);
            if !activity.is_empty() {
                rest.push_str(&" ".repeat(GAP));
                rest.push_str(&activity);
            }
            if right_w > 0 {
                let used = MARKER_WIDTH + name_w + width_of(&rest);
                rest.push_str(&" ".repeat(width.saturating_sub(used + right_w)));
                let (elapsed, tokens) = (elapsed_cell(entry.progress), tokens_cell(entry.progress));
                let right = match (elapsed_w > 0, tokens_w > 0) {
                    (true, true) => {
                        format!("{elapsed:>elapsed_w$} {tokens:>tokens_w$}")
                    }
                    (true, false) => format!("{elapsed:>elapsed_w$}"),
                    _ => format!("{tokens:>tokens_w$}"),
                };
                rest.push_str(&right);
            }
            // Nothing follows the name, so it carries no trailing padding.
            if rest.is_empty()
                && let Some(name) = spans.pop()
            {
                spans.push(Span::styled(
                    name.content.trim_end().to_string(),
                    name.style,
                ));
            } else {
                spans.push(Span::styled(rest, theme.muted));
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, activity: &str, progress: Option<(u64, u64)>) -> Entry {
        Entry {
            mark: Mark::Other,
            marker_style: Style::default(),
            name: name.to_string(),
            name_style: Style::default(),
            activity: Activity::Latest(activity.to_string()),
            progress: progress.map(|(elapsed_secs, output_tokens)| TurnProgress {
                elapsed_secs,
                output_tokens,
            }),
        }
    }

    fn lines(entries: &[Entry], width: usize) -> Vec<String> {
        fit(entries, width, &UiTheme::default())
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    fn list() -> Vec<Entry> {
        vec![
            entry("main", "", Some((5, 40))),
            entry(
                "explorer",
                &"reading the files ".repeat(10),
                Some((65, 1_200)),
            ),
            entry("検証", "short", Some((3_700, 3))),
        ]
    }

    #[test]
    fn a_name_with_sound_marks_keeps_the_time_in_its_column() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::Widget;

        let entries = [
            entry("\u{ff76}\u{ff9e}\u{ff8a}\u{ff9f}", "", Some((5, 0))),
            entry("main", "", Some((5, 0))),
        ];
        let area = Rect::new(0, 0, 40, 1);
        let columns: Vec<_> = fit(&entries, 40, &UiTheme::default())
            .into_iter()
            .map(|line| {
                let mut buffer = Buffer::empty(area);
                ratatui::widgets::Paragraph::new(line).render(area, &mut buffer);
                buffer
                    .content()
                    .iter()
                    .position(|cell| cell.symbol() == "5")
            })
            .collect();
        assert!(
            columns[0].is_some() && columns[0] == columns[1],
            "{columns:?}"
        );
    }

    #[test]
    fn columns_line_up_at_any_width_with_time_and_tokens_intact() {
        for width in [40, 80, 120] {
            let rows = lines(&list(), width);
            for row in &rows {
                assert_eq!(Span::raw(row.as_str()).width(), width, "{row:?}");
            }
            assert!(rows[0].ends_with("5s   \u{2193} 40"), "{rows:?}");
            assert!(rows[1].ends_with("1m 05s \u{2193} 1.2k"), "{rows:?}");
            assert!(rows[2].ends_with("1h 01m    \u{2193} 3"), "{rows:?}");
            // The names share one column, so the activity starts at one place.
            assert!(rows[1].starts_with("○ explorer  reading"), "{rows:?}");
            assert!(rows[2].starts_with("○ 検証      short"), "{rows:?}");
        }
    }

    #[test]
    fn the_activity_is_cut_before_the_name_and_the_figures() {
        let rows = lines(&list(), 30);
        assert!(rows[1].starts_with("○ explorer  "), "{rows:?}");
        assert!(rows[1].ends_with("1m 05s \u{2193} 1.2k"), "{rows:?}");
        assert!(
            rows[1].contains("rea") && !rows[1].contains("reading"),
            "{rows:?}"
        );
    }

    #[test]
    fn a_narrow_list_drops_tokens_then_time_and_never_overflows() {
        for width in 0..30 {
            for row in lines(&list(), width) {
                assert!(Span::raw(row.as_str()).width() <= width, "{width}: {row:?}");
            }
        }
        let rows = lines(&list(), 18);
        assert!(rows[1].ends_with("1m 05s"), "{rows:?}");
        assert!(!rows[1].contains('\u{2193}'), "{rows:?}");
    }

    #[test]
    fn a_stopped_rows_outcome_stays_whole_beside_a_running_rows_figures() {
        let stopped = Entry {
            activity: Activity::Ended(OutcomeKind::Completed),
            ..entry("worker", "", None)
        };
        let entries = [stopped, entry("explorer", "reading", Some((65, 1_200)))];
        for width in 14..40 {
            let rows = lines(&entries, width);
            assert!(rows[0].contains("completed"), "{width}: {rows:?}");
            assert!(
                rows.iter()
                    .all(|row| Span::raw(row.as_str()).width() <= width),
                "{width}: {rows:?}"
            );
        }
        // Room for the figures as well keeps them.
        assert!(lines(&entries, 40)[1].ends_with("1m 05s \u{2193} 1.2k"));
    }
}
