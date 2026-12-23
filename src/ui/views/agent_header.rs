//! Pure agent-header helpers the views and the projection share: the status badge and header
//! line, the header line of a delegated result, and the thinking-tick decision.

use std::sync::Arc;

use crate::agent::types::{AgentColor, Item, ReasoningItemStatus, RunOutcome, Session, Turn};
use crate::ui::component::Memo;
use crate::ui::store::turn::SessionTurns;
use crate::ui::theme::UiTheme;
use crate::ui::views::projection::{
    Content, Fill, LogicalLine, RenderedSession, truncate_to_display_width,
};
use crate::ui::views::text::one_line;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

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
pub(crate) fn session_needs_tick_reprojection(session: &Session) -> bool {
    turns_need_tick_reprojection(session.turns())
}

pub(crate) fn turns_need_tick_reprojection(turns: &imbl::Vector<Arc<Turn>>) -> bool {
    turns.iter().any(|turn| match &**turn {
        Turn::Assistant(assistant) => assistant.items().iter().any(|item| {
            matches!(
                &**item,
                Item::Reasoning(thinking) if thinking.status() == ReasoningItemStatus::Running
            )
        }),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            false
        }
    })
}

/// Whether the root Session needs the thinking tick, scanned once per turns vector rather than
/// once per frame.
pub(crate) type TickReprojectionMemo = Memo<SessionTurns, bool>;

pub(crate) fn status(outcome: Option<&RunOutcome>) -> &'static str {
    match outcome {
        None => "running",
        Some(RunOutcome::Completed { .. }) => "completed",
        Some(RunOutcome::Failed { .. }) => "failed · incomplete",
        Some(RunOutcome::Cancelled { .. }) => "canceled · incomplete",
        Some(RunOutcome::Interrupted { .. }) => "interrupted · incomplete",
    }
}

/// The fixed hash selects a theme slot, independent of process seed or launch order.
pub(crate) fn identity_color(name: &str, configured: Option<AgentColor>, theme: &UiTheme) -> Color {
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

pub(crate) fn badge(name: &str, color: Option<AgentColor>, theme: &UiTheme) -> Span<'static> {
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

pub(crate) fn header(
    name: &str,
    color: Option<AgentColor>,
    label: &str,
    outcome: Option<&RunOutcome>,
    theme: &UiTheme,
    tick: usize,
    width: u16,
) -> Line<'static> {
    header_for(
        name,
        color,
        label,
        outcome.map(OutcomeKind::from),
        theme,
        tick,
        width,
    )
}

/// Which way a child's run ended, without the response text, so props can carry and compare it
/// without cloning the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutcomeKind {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl From<&RunOutcome> for OutcomeKind {
    fn from(outcome: &RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed { .. } => Self::Completed,
            RunOutcome::Failed { .. } => Self::Failed,
            RunOutcome::Cancelled { .. } => Self::Cancelled,
            RunOutcome::Interrupted { .. } => Self::Interrupted,
        }
    }
}

impl OutcomeKind {
    /// How a row or header says the run ended.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "canceled",
            Self::Interrupted => "interrupted",
        }
    }

    /// The colour of the dot or marker that goes with [`label`](Self::label).
    pub(crate) fn style(self, theme: &UiTheme) -> Style {
        match self {
            Self::Completed => theme.badge_ok,
            Self::Failed => theme.badge_bad,
            Self::Cancelled | Self::Interrupted => theme.muted,
        }
    }
}

/// [`header`] from an outcome kind.
pub(crate) fn header_for(
    name: &str,
    color: Option<AgentColor>,
    label: &str,
    outcome: Option<OutcomeKind>,
    theme: &UiTheme,
    tick: usize,
    width: u16,
) -> Line<'static> {
    let dot = match outcome {
        None => Style::default()
            .fg(identity_color(name, color, theme))
            .add_modifier(if (tick / 2).is_multiple_of(2) {
                Modifier::BOLD
            } else {
                Modifier::DIM
            }),
        Some(outcome) => outcome.style(theme),
    };
    let status = outcome.map_or_else(String::new, |outcome| format!(" · {}", outcome.label()));
    let width = if width == 0 {
        usize::MAX
    } else {
        usize::from(width)
    };
    let truncate = truncate_to_display_width;
    let suffix_width = Span::raw(status.as_str()).width();
    // Prefer the outcome over the badge and assignment when the terminal is narrow.
    if let Some(outcome) = outcome
        && width < 2 + suffix_width + 3
    {
        let outcome = outcome.label();
        return if width >= 2 + outcome.len() {
            Line::from(vec![Span::styled("⏺ ", dot), Span::raw(outcome)])
        } else {
            Line::from(Span::styled(truncate(outcome, width), dot))
        };
    }
    if width < 4 {
        return Line::from(Span::styled(truncate("⏺ ", width), dot));
    }
    let mut name_badge = badge(name, color, theme);
    // Resolve the color before truncating, so automatic identity survives resizing.
    let name = one_line(name);
    let name_width = width.saturating_sub(4 + suffix_width);
    name_badge.content = format!(" {} ", truncate(&name, name_width)).into();
    let label_width = width.saturating_sub(2 + name_badge.width() + suffix_width);
    let label = format!(" {}", one_line(label));
    Line::from(vec![
        Span::styled("⏺ ", dot),
        name_badge,
        Span::raw(format!("{}{}", truncate(&label, label_width), status)),
    ])
}

/// A Delegated Result in scrollback is its header line alone: outcome, never the response.
pub(crate) fn final_lines(
    attribution: &crate::agent::types::ResultAttribution,
    theme: &UiTheme,
    width: u16,
) -> Vec<Line<'static>> {
    let mut prefix = header(
        &attribution.definition,
        attribution.color,
        &attribution.label,
        Some(&attribution.outcome),
        theme,
        0,
        width,
    )
    .spans;
    // The dot is the header's gutter; a terminal too narrow for it gets the outcome alone.
    let gutter = prefix
        .first()
        .is_some_and(|span| span.content.starts_with('⏺'));
    let text = prefix.split_off(usize::from(gutter));
    LogicalLine {
        content: Content::Spans { prefix, text },
        fill: Fill::None,
    }
    .rows(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{AssistantTurn, TurnStatus};

    fn timestamp() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn reasoning_turn(status: ReasoningItemStatus) -> Turn {
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            timestamp(),
            vec![Item::Reasoning(crate::agent::types::ReasoningItem::new(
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
