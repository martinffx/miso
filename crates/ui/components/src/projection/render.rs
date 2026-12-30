use super::block::{
    AnswerBlock, BadgeTone, CardMarker, ItemCard, ItemKind, QueueHint, RenderBlock,
    RenderedContentBlock, RenderedLine, RenderedPreLineKind, Repeat, ShellTail, UserBlock,
    UserBlockState, Verbosity,
};
use super::logical::{Content, Fill, LogicalLine, Wrap};
use super::tool_input::file_name;
use crate::markdown::HighlightCache;
use crate::markdown::copy::CopyLine;
use crate::markdown::review::review_lines;
use crate::text::{WrappedRow, approval_text, sanitize_terminal_text};
use crate::theme::UiTheme;
use miso_core::types::ApprovedPlan;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

const SESSION_WRAP_RIGHT_MARGIN: usize = 1;
/// The gutter of an answer's first row.
pub(crate) const ANSWER_GUTTER: &str = "⏺ ";

pub fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }

    let mut result = String::new();
    let mut used_width = 0;
    for ch in text.chars() {
        let ch_width = char_display_width(ch);
        if used_width + ch_width > max_width {
            break;
        }
        result.push(ch);
        used_width += ch_width;
    }
    result
}

pub(super) fn summarize_tool_input(text: &str) -> Option<String> {
    let sanitized = sanitize_terminal_text(text);
    let first_line = sanitized
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())?;

    Some(truncate_to_display_width(first_line, 80))
}

/// A block's logical lines. Some were cut to `width`, so they are built again for another width.
pub(super) fn block_lines(
    block: &RenderBlock,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> Vec<LogicalLine> {
    match block {
        RenderBlock::UserBlock(user) => user_block_lines(user, theme),
        RenderBlock::ItemCard(card) => {
            // Only cards inside an open Work Group get the extra indent.
            let level = match verbosity {
                Verbosity::Quiet => Verbosity::Normal,
                other => other,
            };
            item_card_lines(card, theme, width, level, None)
        }
        RenderBlock::AnswerBlock(answer) => answer_block_lines(answer, theme),
        RenderBlock::PlanApproved(plan) => {
            plan_lines(plan, theme, width, &mut HighlightCache::default())
        }
    }
}

/// The "Plan approved" block: the whole plan, hiding none of it, then the user's note as typed.
pub(crate) fn plan_lines(
    plan: &ApprovedPlan,
    theme: &UiTheme,
    width: u16,
    code: &mut HighlightCache,
) -> Vec<LogicalLine> {
    let mut header = vec![Span::styled("Plan approved", theme.accent_bold)];
    if let Some(name) = file_name(&plan.path) {
        header.push(Span::styled(format!("({name})"), theme.item_card_body));
    }
    let marker = vec![Span::styled("⏺ ", theme.badge_ok)];
    // Every line is numbered, as the plan's own numbers must stay in order behind the header.
    let mut lines = vec![fitted_line(marker, header).with_number(0)];
    let mut append = |more: Vec<LogicalLine>| {
        let first = lines.last().map_or(0, |line| line.number(0) + 1);
        lines.extend(more.into_iter().enumerate().map(|(index, line)| {
            let number = first + line.number(index);
            line.with_number(number)
        }));
    };
    append(review_lines(&plan.markdown, theme, width, code));
    if let Some(note) = &plan.note {
        let mut label = text_lines(
            [
                (String::new(), Style::default()),
                ("Note:".into(), theme.muted),
            ]
            .into_iter(),
            "  ",
            Wrap::Word,
            Fill::None,
        );
        label.extend(text_lines(
            approval_text(note.as_str())
                .split('\n')
                .map(|line| (line.to_string(), theme.item_card_body)),
            "  ",
            Wrap::Word,
            Fill::None,
        ));
        append(label);
    }
    lines
}

fn user_block_lines(user: &UserBlock, theme: &UiTheme) -> Vec<LogicalLine> {
    let (style, hint) = match &user.state {
        UserBlockState::Sent => (theme.user_block_text, None),
        UserBlockState::Queued(hint) => (theme.muted, hint.as_ref()),
    };
    let mut lines = Vec::new();
    for text in &user.texts {
        if !lines.is_empty() {
            lines.extend(text_lines(
                std::iter::once((String::new(), Style::default())),
                "",
                Wrap::Character,
                Fill::None,
            ));
        }
        // Only the first line carries the `>`; the rest line up under it.
        lines.extend(text_lines(
            sanitize_terminal_text(text)
                .split('\n')
                .map(|line| (line.to_string(), style)),
            "> ",
            Wrap::Character,
            Fill::Row(theme.user_block),
        ));
    }
    lines.extend(hint.map(|hint| hint_line(hint, theme)));
    lines
}

/// The row under the last queued message. It is all gutter and marked as drawn only, so no copy
/// or find holds it.
fn hint_line(hint: &QueueHint, theme: &UiTheme) -> LogicalLine {
    let text = match hint {
        QueueHint::Queued => "⎿  Queued".to_string(),
        QueueHint::SendNow(key) => format!("⎿  Queued · {key} to send now"),
        QueueHint::Sending => "⎿  Sending…".to_string(),
    };
    let content = Content::Spans {
        prefix: vec![Span::styled(text, theme.muted)],
        text: Vec::new(),
    };
    let mut line = LogicalLine::new(content, Fill::None);
    line.copy = Some(Box::new(CopyLine::Spacer));
    line
}

/// One block of source lines, whose first row alone carries the `gutter`.
pub(crate) fn text_lines(
    lines: impl Iterator<Item = (String, Style)>,
    gutter: &'static str,
    wrap: Wrap,
    fill: Fill,
) -> Vec<LogicalLine> {
    lines
        .enumerate()
        .map(|(index, (text, style))| {
            let content = Content::Text {
                gutter,
                shows_gutter: index == 0,
                text,
                style,
                wrap,
            };
            LogicalLine::new(content, fill)
        })
        .collect()
}

/// A row already laid out, padded in the default style.
fn fitted_line(prefix: Vec<Span<'static>>, text: Vec<Span<'static>>) -> LogicalLine {
    LogicalLine::new(
        Content::Spans { prefix, text },
        Fill::After(Style::default()),
    )
}

/// A repeated run always hides members, even when they have no body.
pub(super) fn hides_detail(card: &ItemCard) -> bool {
    matches!(card.repeat, Repeat::Last { .. }) || (!card.body_in_normal && !card.body.is_empty())
}

pub(super) fn item_card_lines(
    card: &ItemCard,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
    disclosure: Option<bool>,
) -> Vec<LogicalLine> {
    let nested = verbosity == Verbosity::Quiet;
    if card.kind == ItemKind::Thinking {
        return thinking_card_lines(card, theme, nested);
    }

    // Only verbose draws every card of a run.
    let verbose = verbosity == Verbosity::Verbose || disclosure == Some(true);
    let (tone, run_count) = match (&card.repeat, verbose) {
        (Repeat::Folded, false) => return Vec::new(),
        (Repeat::Last { count, tone }, false) => (Some(*tone), Some(*count)),
        _ => (card.badge.as_ref().map(|badge| badge.tone), None),
    };
    let mut lines = Vec::new();
    let summary = card
        .summary
        .as_deref()
        .and_then(summarize_tool_input)
        .unwrap_or_default();
    let marker_style = tone
        .map(|tone| badge_style(tone, theme))
        .unwrap_or(theme.item_card_prefix);
    let glyph = match disclosure {
        Some(true) => "▾",
        Some(false) => "▸",
        None => match card.marker {
            CardMarker::Item => "⏺",
            CardMarker::User => ">",
        },
    };
    let mut gutter = Vec::new();
    if nested {
        gutter.push(Span::raw("  "));
    }
    gutter.extend([Span::styled(glyph, marker_style), Span::raw(" ")]);
    let mut header = vec![Span::styled(
        sanitize_terminal_text(&card.title),
        item_kind_style(card.kind, theme),
    )];
    if !summary.is_empty() {
        header.push(Span::styled("(", theme.item_card_body));
        header.push(Span::styled(summary, theme.item_card_body));
        header.push(Span::styled(")", theme.item_card_body));
    }
    if let Some(count) = run_count {
        header.push(Span::styled(format!(" ×{count}"), theme.item_card_body));
    }

    lines.push(fitted_line(gutter, header));

    if let Some(tail) = &card.tail {
        lines.extend(shell_tail_lines(tail, theme, width, nested));
    }

    if !verbose && !card.body_in_normal {
        return lines;
    }

    let (body_lines, hidden_line_count) = item_card_body_lines(card, theme, nested);
    lines.extend(body_lines);

    if hidden_line_count > 0 {
        lines.push(fitted_line(
            vec![Span::styled(
                if nested { "      " } else { "    " },
                theme.muted,
            )],
            vec![Span::styled(
                format!("... {hidden_line_count} lines hidden"),
                theme.muted,
            )],
        ));
    }

    lines
}

/// A running shell call's output under its header in normal and verbose:
///
/// ```text
///   ⎿  ... 97 earlier lines
///      line 98
///      line 100  (14s)
/// ```
///
/// The timer follows the last row, which stands alone as `⎿  (14s)` while there is no output.
fn shell_tail_lines(
    tail: &ShellTail,
    theme: &UiTheme,
    width: u16,
    nested: bool,
) -> Vec<LogicalLine> {
    let (first, rest) = if nested {
        ("    ⎿  ", "       ")
    } else {
        ("  ⎿  ", "     ")
    };
    let timer = tail
        .elapsed_secs
        .map(|secs| format!("({})", crate::thinking_indicator::format_duration(secs)));
    let mut rows: Vec<(String, Style)> = Vec::new();
    if tail.earlier_lines > 0 {
        let plural = if tail.earlier_lines == 1 { "" } else { "s" };
        rows.push((
            format!("... {} earlier line{plural}", tail.earlier_lines),
            theme.muted,
        ));
    }
    rows.extend(
        tail.lines
            .iter()
            .map(|line| (sanitize_terminal_text(line), theme.pre_text)),
    );
    let room = content_width(usize::from(width), display_width(first));
    let mut lines = Vec::with_capacity(rows.len().max(1));
    if rows.is_empty() {
        if timer.is_none() {
            return Vec::new();
        }
        rows.push((String::new(), theme.muted));
    }
    let last = rows.len() - 1;
    for (index, (text, style)) in rows.into_iter().enumerate() {
        let prefix = if index == 0 { first } else { rest };
        let mut spans = Vec::new();
        match (&timer, index == last) {
            (Some(timer), true) if text.is_empty() => {
                spans.push(Span::styled(timer.clone(), theme.muted));
            }
            (Some(timer), true) => {
                let suffix = format!("  {timer}");
                let text = truncate_to_display_width(
                    &text,
                    room.saturating_sub(display_width(&suffix)).max(1),
                );
                spans.push(Span::styled(text, style));
                spans.push(Span::styled(suffix, theme.muted));
            }
            _ => spans.push(Span::styled(truncate_to_display_width(&text, room), style)),
        }
        let gutter = vec![Span::styled(prefix, theme.item_card_body)];
        lines.push(fitted_line(gutter, spans));
    }
    lines
}

fn thinking_card_lines(card: &ItemCard, theme: &UiTheme, nested: bool) -> Vec<LogicalLine> {
    text_lines(
        sanitize_terminal_text(&card.title)
            .split('\n')
            .map(|line| (line.to_string(), theme.thinking_accent)),
        if nested { "  " } else { "" },
        Wrap::Character,
        Fill::After(theme.thinking_accent),
    )
}

fn answer_block_lines(answer: &AnswerBlock, theme: &UiTheme) -> Vec<LogicalLine> {
    answer
        .blocks
        .iter()
        .flat_map(|block| content_block_lines(block, theme, ANSWER_GUTTER, usize::MAX).0)
        .collect()
}

fn blank_lines(count: usize, style: Style, width: u16) -> Vec<RenderedLine> {
    (0..count)
        .map(|_| blank_line(style, width))
        .collect::<Vec<_>>()
}

fn blank_line(style: Style, width: u16) -> RenderedLine {
    if style.bg.is_some() && width > 0 {
        Line::from(Span::styled(
            " ".repeat(usize::from(width)),
            Style::default().bg(style.bg.unwrap_or_default()),
        ))
        .style(style)
    } else {
        Line::default().style(style)
    }
}

fn item_card_body_lines(
    card: &ItemCard,
    theme: &UiTheme,
    nested: bool,
) -> (Vec<LogicalLine>, usize) {
    let mut lines = Vec::new();
    let mut remaining_logical_lines = 5;
    if card.kind == ItemKind::Question {
        remaining_logical_lines = usize::MAX;
    }
    let mut hidden_logical_lines = 0;

    for block in &card.body {
        let gutter = match (nested, lines.is_empty()) {
            (true, true) => "    - ",
            (true, false) => "      ",
            (false, true) => "  - ",
            (false, false) => "    ",
        };
        let limit = match block {
            RenderedContentBlock::Diff(_) => usize::MAX,
            _ => remaining_logical_lines,
        };
        let (mut block_lines, used_logical_lines, total_logical_lines) =
            content_block_lines(block, theme, gutter, limit);
        lines.append(&mut block_lines);
        remaining_logical_lines = remaining_logical_lines.saturating_sub(used_logical_lines);
        hidden_logical_lines += total_logical_lines.saturating_sub(used_logical_lines);
    }

    (lines, hidden_logical_lines)
}

pub(super) fn prepend_blank_lines(
    mut lines: Vec<RenderedLine>,
    count: usize,
    style: Style,
    width: u16,
) -> Vec<RenderedLine> {
    if count == 0 {
        return lines;
    }

    let mut prefixed = blank_lines(count, style, width);
    prefixed.append(&mut lines);
    prefixed
}

/// The first `remaining_logical_lines` of `block`, with how many it used and how many it has.
fn content_block_lines(
    block: &RenderedContentBlock,
    theme: &UiTheme,
    gutter: &'static str,
    remaining_logical_lines: usize,
) -> (Vec<LogicalLine>, usize, usize) {
    let fill = Fill::After(Style::default());
    match block {
        RenderedContentBlock::Paragraph(paragraph) => {
            let sanitized = sanitize_terminal_text(&paragraph.text);
            let logical_lines: Vec<&str> = sanitized.split('\n').collect();
            let total_logical_lines = logical_lines.len();
            let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
            // Splitting the rejoined text gives one blank row even when no lines are left to show.
            let limited_text = logical_lines[..used_logical_lines].join("\n");
            let mut lines = text_lines(
                limited_text
                    .split('\n')
                    .map(|line| (line.to_string(), theme.item_card_body)),
                gutter,
                Wrap::Word,
                fill,
            );
            // An empty line of a paragraph draws no gutter.
            for line in &mut lines {
                if matches!(&line.content, Content::Text { text, .. } if text.is_empty()) {
                    *line = fitted_line(Vec::new(), Vec::new());
                }
            }

            (lines, used_logical_lines, total_logical_lines)
        }
        RenderedContentBlock::Pre(pre) | RenderedContentBlock::Diff(pre) => {
            let total_logical_lines = pre.lines.len();
            let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
            let lines = text_lines(
                pre.lines.iter().take(used_logical_lines).map(|line| {
                    let style = match line.kind {
                        RenderedPreLineKind::Add => theme.diff_add,
                        RenderedPreLineKind::Delete => theme.diff_delete,
                        RenderedPreLineKind::Hunk => theme.muted,
                        RenderedPreLineKind::Context => theme.pre_text,
                    };
                    (line.text.clone(), style)
                }),
                gutter,
                Wrap::Character,
                fill,
            );

            (lines, used_logical_lines, total_logical_lines)
        }
    }
}

pub fn split_and_wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let sanitized = sanitize_terminal_text(text);
    let mut lines = Vec::new();

    for logical_line in sanitized.split('\n') {
        lines.extend(
            wrap_logical_line(logical_line, width)
                .into_iter()
                .map(|row| row.text),
        );
    }

    lines
}

pub(crate) fn wrap_logical_line(logical_line: &str, width: usize) -> Vec<WrappedRow> {
    let width = width.max(1);
    if logical_line.is_empty() {
        return vec![WrappedRow::default()];
    }

    let mut lines = Vec::new();
    let mut current = WrappedRow::default();
    let mut current_width = 0;

    for (at, ch) in logical_line.char_indices() {
        let ch_width = char_display_width(ch);
        if current_width > 0 && current_width + ch_width > width {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }

        current.push(&logical_line[at..at + ch.len_utf8()], at);
        current_width += ch_width;
    }

    if !current.text.is_empty() {
        lines.push(current);
    }

    lines
}

fn char_display_width(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

pub(super) fn display_width(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

pub(super) fn content_width(width: usize, indent_width: usize) -> usize {
    if width == 0 {
        usize::MAX
    } else {
        width
            .saturating_sub(indent_width)
            .saturating_sub(SESSION_WRAP_RIGHT_MARGIN)
            .max(1)
    }
}

fn item_kind_style(kind: ItemKind, theme: &UiTheme) -> Style {
    match kind {
        ItemKind::Thinking => theme.thinking_accent,
        ItemKind::Question => theme.accent_bold,
        ItemKind::Shell => theme.shell_accent,
        ItemKind::Search => theme.search_accent,
        ItemKind::Read => theme.read_accent,
        ItemKind::Write => theme.edit_accent,
        ItemKind::Edit => theme.edit_accent,
        ItemKind::Web => theme.web_accent,
        ItemKind::Docs => theme.docs_accent,
        ItemKind::Git => theme.git_accent,
        ItemKind::Permission => theme.permission_accent,
        ItemKind::Error => theme.error_accent,
        ItemKind::Unknown => theme.item_card_prefix,
    }
}

fn badge_style(tone: BadgeTone, theme: &UiTheme) -> Style {
    match tone {
        BadgeTone::Ok => theme.badge_ok,
        BadgeTone::Warn => theme.badge_warn,
        BadgeTone::Bad => theme.badge_bad,
        BadgeTone::Info => theme.badge_info,
        #[cfg(test)]
        BadgeTone::Edit => theme.badge_edit,
    }
}
