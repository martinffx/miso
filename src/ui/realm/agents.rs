use super::slash::PickerItem;
use super::text::sanitize_terminal_text;
use crate::agent::types::{AgentColor, RunOutcome, Session, SessionKind};
use crate::ui::theme::UiTheme;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Debug)]
pub(crate) struct Inspector {
    pub session_id: uuid::Uuid,
    pub scroll: usize,
}

pub(crate) fn status(session: &Session) -> &'static str {
    match session.delegation().and_then(|d| d.outcome.as_ref()) {
        None => "running",
        Some(RunOutcome::Completed { .. }) => "completed",
        Some(RunOutcome::Failed { .. }) => "failed · incomplete",
        Some(RunOutcome::Cancelled { .. }) => "canceled · incomplete",
        Some(RunOutcome::Interrupted { .. }) => "interrupted · incomplete",
    }
}

pub(crate) fn picker_items<'a>(
    sessions: impl Iterator<Item = &'a Session>,
    hidden: &std::collections::HashSet<uuid::Uuid>,
    launch_order: &std::collections::HashMap<uuid::Uuid, u64>,
) -> Vec<PickerItem> {
    let mut children: Vec<_> = sessions
        .filter(|s| matches!(s.kind(), SessionKind::Delegated(_)))
        .collect();
    children.sort_by_key(|s| {
        (
            launch_order.get(&s.id()).copied().unwrap_or(u64::MAX),
            s.id(),
        )
    });
    children
        .into_iter()
        .map(|s| {
            let d = match s.kind() {
                SessionKind::Delegated(metadata) => metadata,
                SessionKind::Root => unreachable!("filtered to delegated sessions above"),
            };
            let description = if d.outcome.is_none() {
                format!(
                    "running · {} · Space toggle · Enter inspect",
                    if hidden.contains(&s.id()) {
                        "hidden"
                    } else {
                        "visible"
                    }
                )
            } else {
                format!("{} · Enter inspect", status(s))
            };
            let mut item = PickerItem::new(s.id().to_string(), &d.label, description);
            item.agent_badge = Some((d.definition.clone(), d.color));
            item
        })
        .collect()
}

pub(crate) fn progress_chunks(
    progress: &crate::tool::context::ToolProgress,
) -> Vec<crate::agent::shell::ShellOutputChunk> {
    progress
        .data
        .as_ref()
        .and_then(|data| data.get("chunks"))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_else(|| {
            vec![crate::agent::shell::ShellOutputChunk::Stdout(
                progress.text.clone(),
            )]
        })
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
        format!(
            " {} ",
            sanitize_terminal_text(name).replace(['\n', '\r', '\t'], " ")
        ),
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
    let (dot, status) = match outcome {
        None => (
            Style::default()
                .fg(identity_color(name, color, theme))
                .add_modifier(if (tick / 2).is_multiple_of(2) {
                    Modifier::BOLD
                } else {
                    Modifier::DIM
                }),
            "",
        ),
        Some(RunOutcome::Completed { .. }) => (theme.badge_ok, " · completed"),
        Some(RunOutcome::Failed { .. }) => (theme.badge_bad, " · failed"),
        Some(RunOutcome::Cancelled { .. }) => (theme.muted, " · canceled"),
        Some(RunOutcome::Interrupted { .. }) => (theme.muted, " · interrupted"),
    };
    let width = if width == 0 {
        usize::MAX
    } else {
        usize::from(width)
    };
    let truncate = super::projection::truncate_to_display_width;
    let suffix_width = Span::raw(status).width();
    // Prefer the outcome over the badge and assignment when the terminal is narrow.
    if !status.is_empty() && width < 2 + suffix_width + 3 {
        let outcome = status.trim_start_matches(" · ");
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
    let name = sanitize_terminal_text(name).replace(['\n', '\r', '\t'], " ");
    let name_width = width.saturating_sub(4 + suffix_width);
    name_badge.content = format!(" {} ", truncate(&name, name_width)).into();
    let label_width = width.saturating_sub(2 + name_badge.width() + suffix_width);
    let label = format!(
        " {}",
        sanitize_terminal_text(label).replace(['\n', '\r', '\t'], " ")
    );
    Line::from(vec![
        Span::styled("⏺ ", dot),
        name_badge,
        Span::raw(format!("{}{}", truncate(&label, label_width), status)),
    ])
}

pub(crate) fn final_lines(
    attribution: &crate::agent::types::ResultAttribution,
    theme: &UiTheme,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![header(
        &attribution.definition,
        attribution.color,
        &attribution.label,
        Some(&attribution.outcome),
        theme,
        0,
        width,
    )];
    let response = attribution.outcome.response();
    let text = match &attribution.outcome {
        RunOutcome::Failed { error, .. } => format!("Error: {error}\n{response}"),
        _ => response.to_string(),
    };
    let body = super::projection::split_and_wrap_lines(
        &text,
        if width == 0 {
            usize::MAX
        } else {
            usize::from(width.saturating_sub(4).max(1))
        },
    );
    lines.extend(
        body.into_iter()
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|line| Line::from(Span::styled(format!("    {line}"), theme.answer_text))),
    );
    lines
}
