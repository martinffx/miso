//! Pure agent-header helpers the views and the projection share: the status badge, the header
//! line of a delegated result, and the thinking-tick decision.

use crate::Memo;
use crate::projection::{Content, Fill, LogicalLine, RenderedSession, truncate_to_display_width};
use crate::text::one_line;
use crate::theme::UiTheme;
use miso_core::turn::{SessionTurns, turns_need_tick_reprojection};
use miso_core::types::{AgentColor, RunOutcome, Session};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use std::sync::Arc;

/// The fewest cells of a cut failure reason worth showing.
const REASON_MIN: usize = 8;

/// The last `count` non-blank lines of `rendered`, copying only as much of its end as needed.
pub(crate) fn last_non_blank_lines(rendered: &RenderedSession, count: usize) -> Vec<Line<'static>> {
    let mut window = count.max(16);
    loop {
        let mut lines: Vec<_> = rendered
            .tail(window)
            .into_iter()
            .filter(|line| !line.to_string().trim().is_empty())
            .collect();
        if lines.len() >= count || window >= rendered.len() {
            lines.drain(..lines.len().saturating_sub(count));
            return lines;
        }
        window *= 2;
    }
}

/// Whether a reasoning item is still running, so the child's lines read the thinking tick.
/// False otherwise, so a cache keyed on this (rather than the raw tick counter) stays valid
/// across idle ticks.
pub fn session_needs_tick_reprojection(session: &Session) -> bool {
    turns_need_tick_reprojection(session.turns())
}

/// Whether the root Session needs the thinking tick, scanned once per turns vector rather than
/// once per frame.
pub type TickReprojectionMemo = Memo<SessionTurns, bool>;

pub fn status(outcome: Option<&RunOutcome>) -> &'static str {
    match outcome {
        None => "running",
        Some(RunOutcome::Completed { .. }) => "completed",
        Some(RunOutcome::Failed { .. }) => "failed · incomplete",
        Some(RunOutcome::Cancelled { .. }) => "canceled · incomplete",
        Some(RunOutcome::Interrupted { .. }) => "interrupted · incomplete",
    }
}

/// The fixed hash selects a theme slot, independent of process seed or launch order.
pub fn identity_color(name: &str, configured: Option<AgentColor>, theme: &UiTheme) -> Color {
    if let Some(color) = configured {
        return match color {
            AgentColor::Red => Color::Red,
            AgentColor::Blue => Color::Blue,
            AgentColor::Green => Color::Green,
            AgentColor::Yellow => Color::Yellow,
            AgentColor::Purple => Color::Magenta,
            AgentColor::Orange => Color::Rgb(255, 165, 0),
            AgentColor::Pink => Color::Rgb(255, 105, 180),
            AgentColor::Cyan => Color::Cyan,
        };
    }
    let palette = [
        theme.accent,
        theme.thinking_accent.fg.unwrap_or(theme.accent),
        theme.shell_accent.fg.unwrap_or(theme.accent),
        theme.search_accent.fg.unwrap_or(theme.accent),
        theme.read_accent.fg.unwrap_or(theme.accent),
        theme.edit_accent.fg.unwrap_or(theme.accent),
        theme.docs_accent.fg.unwrap_or(theme.accent),
        theme.permission_accent.fg.unwrap_or(theme.accent),
    ];
    let hash = name.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    palette[hash as usize % palette.len()]
}

pub fn badge(name: &str, color: Option<AgentColor>, theme: &UiTheme) -> Span<'static> {
    let background = identity_color(name, color, theme);
    let foreground = match background {
        Color::Blue | Color::Red | Color::Magenta => Color::White,
        Color::Rgb(r, g, b)
            if 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000 =>
        {
            Color::White
        }
        _ => Color::Black,
    };
    Span::styled(
        format!(" {} ", one_line(name)),
        Style::default().fg(foreground).bg(background),
    )
}

/// Which way a child's run ended, without the response text, so props can carry and compare it
/// without cloning the response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeKind {
    Completed,
    /// With the first line of the error, empty when it has none.
    Failed(Arc<str>),
    Cancelled,
    Interrupted,
}

impl From<&RunOutcome> for OutcomeKind {
    fn from(outcome: &RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed { .. } => Self::Completed,
            RunOutcome::Failed { error, .. } => Self::Failed(first_line(error)),
            RunOutcome::Cancelled { .. } => Self::Cancelled,
            RunOutcome::Interrupted { .. } => Self::Interrupted,
        }
    }
}

/// The first line of `error` that says something, safe to draw.
fn first_line(error: &str) -> Arc<str> {
    error
        .lines()
        .map(one_line)
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().into())
        .unwrap_or_default()
}

impl OutcomeKind {
    /// The [`label`](Self::label), and for a failure as much of why as the rest of `room` cells
    /// holds. The label is never cut.
    pub(crate) fn ended(&self, room: usize) -> String {
        let label = self.label();
        if let Self::Failed(reason) = self
            && !reason.is_empty()
        {
            let room = room.saturating_sub(Span::raw(format!("{label} · ")).width());
            let cut = truncate_to_display_width(reason, room);
            if room >= REASON_MIN || cut == **reason {
                return format!("{label} · {}", cut.trim_end());
            }
        }
        label.to_string()
    }

    /// How a row or header says the run ended.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed(_) => "failed",
            Self::Cancelled => "canceled",
            Self::Interrupted => "interrupted",
        }
    }

    /// The colour of the dot or marker that goes with [`label`](Self::label).
    pub(crate) fn style(&self, theme: &UiTheme) -> Style {
        match self {
            Self::Completed => theme.badge_ok,
            Self::Failed(_) => theme.badge_bad,
            Self::Cancelled | Self::Interrupted => theme.muted,
        }
    }
}

/// A Delegated Result's header as its gutter and its text. A terminal too narrow for the badge
/// gets the outcome, and one too narrow for the dot gets the outcome alone, with no gutter.
fn header_parts(
    name: &str,
    color: Option<AgentColor>,
    label: &str,
    outcome: &OutcomeKind,
    theme: &UiTheme,
    width: u16,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let dot = outcome.style(theme);
    let status = format!(" · {}", outcome.label());
    let width = if width == 0 {
        usize::MAX
    } else {
        usize::from(width)
    };
    let truncate = truncate_to_display_width;
    let suffix_width = Span::raw(status.as_str()).width();
    // Prefer the outcome over the badge and assignment when the terminal is narrow.
    if width < 2 + suffix_width + 3 {
        let outcome = outcome.label();
        return if width >= 2 + outcome.len() {
            (vec![Span::styled("⏺ ", dot)], vec![Span::raw(outcome)])
        } else {
            (
                Vec::new(),
                vec![Span::styled(truncate(outcome, width), dot)],
            )
        };
    }
    let mut name_badge = badge(name, color, theme);
    // Resolve the color before truncating, so automatic identity survives resizing.
    let name = one_line(name);
    let name_width = width.saturating_sub(4 + suffix_width);
    name_badge.content = format!(" {} ", truncate(&name, name_width)).into();
    let label_width = width.saturating_sub(2 + name_badge.width() + suffix_width);
    let label = format!(" {}", one_line(label));
    let label = truncate(&label, label_width);
    // The reason takes only what the badge and assignment leave.
    let used =
        2 + name_badge.width() + Span::raw(label.as_str()).width() + Span::raw(" · ").width();
    let ended = outcome.ended(width.saturating_sub(used));
    (
        vec![Span::styled("⏺ ", dot)],
        vec![name_badge, Span::raw(format!("{label} · {ended}"))],
    )
}

/// A Delegated Result is drawn as its header line alone: outcome and why it failed, never the
/// response. It is cut to `width`.
pub(crate) fn final_line(
    attribution: &miso_core::types::ResultAttribution,
    theme: &UiTheme,
    width: u16,
) -> LogicalLine {
    let (prefix, text) = header_parts(
        &attribution.definition,
        attribution.color,
        &attribution.label,
        &OutcomeKind::from(&attribution.outcome),
        theme,
        width,
    );
    LogicalLine::new(Content::Spans { prefix, text }, Fill::None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::{AssistantTurn, TurnStatus};
    use miso_core::types::{Item, ReasoningItemStatus, Turn};

    fn timestamp() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn reasoning_turn(status: ReasoningItemStatus) -> Turn {
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            timestamp(),
            vec![Item::Reasoning(miso_core::types::ReasoningItem::new(
                "checking", status,
            ))],
        ))
    }

    /// Asks the memo for `session`, counting the scans it runs.
    fn needs_tick(memo: &mut TickReprojectionMemo, session: &Session, scans: &mut usize) -> bool {
        *memo.get(SessionTurns::of(session), |turns| {
            *scans += 1;
            turns.need_tick_reprojection()
        })
    }

    #[test]
    fn tick_reprojection_is_scanned_once_per_turns_vector() {
        let mut memo = TickReprojectionMemo::default();
        let mut scans = 0;
        let mut session = Session::default();
        for _ in 0..12 {
            session
                .turns_mut_for_test()
                .push(reasoning_turn(ReasoningItemStatus::Completed));
        }

        assert!(!needs_tick(&mut memo, &session, &mut scans));
        // Frames over the same turns, including a clone of the Session, reuse the decision.
        for _ in 0..5 {
            assert!(!needs_tick(&mut memo, &session.clone(), &mut scans));
        }
        assert_eq!(scans, 1, "unchanged turns are not rescanned");

        // The last turn's reasoning starts running: same length, a new turn pointer.
        session.turns_mut_for_test().pop();
        session
            .turns_mut_for_test()
            .push(reasoning_turn(ReasoningItemStatus::Running));
        assert!(needs_tick(&mut memo, &session, &mut scans));
        assert_eq!(scans, 2, "a changed turn is rescanned");
        assert!(needs_tick(&mut memo, &session, &mut scans));
        assert_eq!(scans, 2);

        // An equal but separately built turns vector is not `Same`, so it is rescanned too.
        let mut rebuilt = Session::default();
        for turn in session.turns().iter() {
            rebuilt.turns_mut_for_test().push((**turn).clone());
        }
        assert!(needs_tick(&mut memo, &rebuilt, &mut scans));
        assert_eq!(scans, 3);
    }
}
