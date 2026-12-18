use super::block::{
    AnswerBlock, BadgeTone, CardMarker, ItemCard, ItemKind, PreBlock, RenderBlock, RenderedBlocks,
    RenderedContentBlock, RenderedLine, RenderedPreLineKind, Repeat, ShellTail, UserBlock,
    Verbosity,
};
use crate::ui::theme::UiTheme;
use crate::ui::views::text::{sanitize_terminal_text, wrap_words};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

const SESSION_WRAP_RIGHT_MARGIN: usize = 1;

pub(crate) fn truncate_to_display_width(text: &str, max_width: usize) -> String {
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

pub(crate) fn render_blocks_to_lines(
    blocks: &RenderedBlocks,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &blocks.blocks {
        match block {
            RenderBlock::UserBlock(user) => lines.extend(render_user_block(user, theme, width)),
            RenderBlock::ItemCard(card) => {
                lines.extend(render_item_card(card, theme, width, verbosity))
            }
            RenderBlock::AnswerBlock(answer) => {
                lines.extend(render_answer_block(answer, theme, width))
            }
        }
    }

    lines
}

fn render_user_block(user: &UserBlock, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let width = usize::from(width);
    // Only the first line carries the `>`; the rest line up under it.
    let (marker, continuation) = ("> ", "  ");
    let indent_width = display_width(marker);
    let content_width = content_width(width, indent_width);
    let text_style = if user.queued {
        theme.muted
    } else {
        theme.user_block_text
    };
    let mut lines = Vec::new();

    for (index, logical_line) in split_and_wrap_lines(&user.text, content_width)
        .into_iter()
        .enumerate()
    {
        let indent = if index == 0 { marker } else { continuation };
        let padding = if width == 0 {
            String::new()
        } else {
            let visible_width = indent_width + display_width(&logical_line);
            " ".repeat(width.saturating_sub(visible_width))
        };
        lines.push(
            Line::from(Span::styled(
                format!("{indent}{logical_line}{padding}"),
                text_style,
            ))
            .style(theme.user_block),
        );
    }

    lines
}

fn render_item_card(
    card: &ItemCard,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> Vec<RenderedLine> {
    if card.kind == ItemKind::Thinking {
        return render_thinking_card(card, theme, width);
    }

    // Quiet Mode draws a run of identical calls as its last card alone.
    let (tone, run_count) = match (&card.repeat, verbosity) {
        (Repeat::Folded, Verbosity::Quiet) => return Vec::new(),
        (Repeat::Last { count, tone }, Verbosity::Quiet) => (Some(*tone), Some(*count)),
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
    let glyph = match card.marker {
        CardMarker::Item => "⏺",
        CardMarker::User => ">",
    };
    let mut header = vec![Span::styled(glyph, marker_style), Span::raw(" ")];
    header.push(Span::styled(
        sanitize_terminal_text(&card.title),
        item_kind_style(card.kind, theme),
    ));
    if !summary.is_empty() {
        header.push(Span::styled("(", theme.item_card_body));
        header.push(Span::styled(summary, theme.item_card_body));
        header.push(Span::styled(")", theme.item_card_body));
    }
    if let Some(count) = run_count {
        header.push(Span::styled(format!(" ×{count}"), theme.item_card_body));
    }

    let mut header_line = Line::from(header);
    pad_line_to_width(&mut header_line, width, Style::default());
    lines.push(header_line);

    if let Some(tail) = &card.tail {
        lines.extend(render_shell_tail(tail, theme, width));
    }

    if verbosity == Verbosity::Quiet && !card.body_in_quiet {
        return lines;
    }

    let (mut body_lines, hidden_line_count) = render_item_card_body(card, theme, width);

    if hidden_line_count > 0 {
        body_lines.push(Line::from(Span::styled(
            format!("    ... {hidden_line_count} lines hidden"),
            theme.muted,
        )));
    }

    for line in &mut body_lines {
        pad_line_to_width(line, width, Style::default());
    }

    lines.extend(body_lines);

    lines
}

/// A running shell call's output under its header, in either Verbosity mode:
///
/// ```text
///   ⎿  ... 97 earlier lines
///      line 98
///      line 100  (14s)
/// ```
///
/// The timer follows the last row, which stands alone as `⎿  (14s)` while there is no output.
fn render_shell_tail(tail: &ShellTail, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    const FIRST: &str = "  ⎿  ";
    const REST: &str = "     ";
    let timer = tail.elapsed_secs.map(|secs| {
        format!(
            "({})",
            crate::ui::views::thinking_indicator::format_duration(secs)
        )
    });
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
    let room = content_width(usize::from(width), display_width(FIRST));
    let mut lines = Vec::with_capacity(rows.len().max(1));
    if rows.is_empty() {
        if timer.is_none() {
            return Vec::new();
        }
        rows.push((String::new(), theme.muted));
    }
    let last = rows.len() - 1;
    for (index, (text, style)) in rows.into_iter().enumerate() {
        let prefix = if index == 0 { FIRST } else { REST };
        let mut spans = vec![Span::styled(prefix, theme.item_card_body)];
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
        let mut line = Line::from(spans);
        pad_line_to_width(&mut line, width, Style::default());
        lines.push(line);
    }
    lines
}

fn render_thinking_card(card: &ItemCard, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let content_width = content_width(usize::from(width), 0);
    let mut lines = Vec::new();

    for wrapped in split_and_wrap_lines(&card.title, content_width) {
        let mut line = Line::from(Span::styled(wrapped, theme.thinking_accent));
        pad_line_to_width(&mut line, width, theme.thinking_accent);
        lines.push(line);
    }

    lines
}

fn render_answer_block(answer: &AnswerBlock, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &answer.blocks {
        lines.extend(render_content_block(block, theme, width, "⏺ ", "  "));
    }

    for line in &mut lines {
        if line.spans.len() > 1 {
            for span in line.spans.iter_mut().skip(1) {
                if span.style == Style::default() {
                    span.style = theme.answer_text;
                }
            }
        }
        pad_line_to_width(line, width, Style::default());
    }

    lines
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

fn render_item_card_body(
    card: &ItemCard,
    theme: &UiTheme,
    width: u16,
) -> (Vec<RenderedLine>, usize) {
    let mut lines = Vec::new();
    let mut remaining_logical_lines = 5;
    if card.kind == ItemKind::Question {
        remaining_logical_lines = usize::MAX;
    }
    let mut hidden_logical_lines = 0;

    for block in &card.body {
        let (mut block_lines, used_logical_lines, total_logical_lines) =
            render_content_block_limited(
                block,
                theme,
                width,
                if lines.is_empty() { "  - " } else { "    " },
                "    ",
                remaining_logical_lines,
            );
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

fn pad_line_to_width(line: &mut RenderedLine, width: u16, fill_style: Style) {
    if width == 0 {
        return;
    }

    let visible_width = line_display_width(line);
    let width = usize::from(width);
    if visible_width >= width {
        return;
    }

    line.spans
        .push(Span::styled(" ".repeat(width - visible_width), fill_style));
}

fn render_content_block(
    block: &RenderedContentBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
) -> Vec<RenderedLine> {
    match block {
        RenderedContentBlock::Paragraph(paragraph) => render_hanging_text_block(
            &sanitize_terminal_text(&paragraph.text),
            theme.item_card_body,
            width,
            first_prefix,
            continuation_prefix,
        ),
        RenderedContentBlock::Pre(pre) => {
            render_hanging_pre_block(
                pre,
                theme,
                width,
                first_prefix,
                continuation_prefix,
                pre.lines.len(),
            )
            .0
        }
    }
}

fn render_content_block_limited(
    block: &RenderedContentBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
    remaining_logical_lines: usize,
) -> (Vec<RenderedLine>, usize, usize) {
    match block {
        RenderedContentBlock::Paragraph(paragraph) => {
            let sanitized = sanitize_terminal_text(&paragraph.text);
            let logical_lines: Vec<&str> = sanitized.split('\n').collect();
            let total_logical_lines = logical_lines.len();
            let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
            let limited_text = logical_lines
                .iter()
                .take(used_logical_lines)
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            let lines = render_hanging_text_block(
                &limited_text,
                theme.item_card_body,
                width,
                first_prefix,
                continuation_prefix,
            );

            (lines, used_logical_lines, total_logical_lines)
        }
        RenderedContentBlock::Pre(pre) => render_hanging_pre_block(
            pre,
            theme,
            width,
            first_prefix,
            continuation_prefix,
            remaining_logical_lines,
        ),
    }
}

fn render_hanging_text_block(
    text: &str,
    style: Style,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
) -> Vec<RenderedLine> {
    let available_width = content_width(usize::from(width), display_width(first_prefix));
    let mut lines = Vec::new();
    let mut first_visual_line = true;

    for logical_line in text.split('\n') {
        if logical_line.is_empty() {
            lines.push(Line::default());
            first_visual_line = false;
            continue;
        }

        for wrapped in wrap_words(logical_line, available_width) {
            let prefix = if first_visual_line {
                first_prefix
            } else {
                continuation_prefix
            };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{wrapped}"),
                style,
            )));
            first_visual_line = false;
        }
    }

    lines
}

fn render_hanging_pre_block(
    pre: &PreBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
    remaining_logical_lines: usize,
) -> (Vec<RenderedLine>, usize, usize) {
    let total_logical_lines = pre.lines.len();
    let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
    let available_width = content_width(usize::from(width), display_width(first_prefix));
    let mut lines = Vec::new();
    let mut first_visual_line = true;

    for line in pre.lines.iter().take(used_logical_lines) {
        let style = match line.kind {
            RenderedPreLineKind::Add => theme.diff_add,
            RenderedPreLineKind::Delete => theme.diff_delete,
            RenderedPreLineKind::Context => theme.pre_text,
        };

        for wrapped in wrap_logical_line(&line.text, available_width) {
            let prefix = if first_visual_line {
                first_prefix
            } else {
                continuation_prefix
            };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{wrapped}"),
                style,
            )));
            first_visual_line = false;
        }
    }

    (lines, used_logical_lines, total_logical_lines)
}

pub(crate) fn split_and_wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let sanitized = sanitize_terminal_text(text);
    let mut lines = Vec::new();

    for logical_line in sanitized.split('\n') {
        lines.extend(wrap_logical_line(logical_line, width));
    }

    lines
}

pub(in crate::ui::views) fn wrap_logical_line(logical_line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if logical_line.is_empty() {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;

    for ch in logical_line.chars() {
        let ch_width = char_display_width(ch);
        if current_width > 0 && current_width + ch_width > width {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }

        current.push(ch);
        current_width += ch_width;
    }

    if !current.is_empty() {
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

fn line_display_width(line: &RenderedLine) -> usize {
    line.spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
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
