use super::DETAIL_INDENT;
use crate::ui::views::text::{sanitize_terminal_text, wrap_words};
use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// Splits `line` into rows that break at words and are no wider than `width` as the terminal
/// draws them. [`wrap_words`] picks the breaks; each row is then re-measured the way ratatui
/// draws it: graphemes, each with its own cell width. A row measured any other way can be wider
/// than it looks (a base character plus U+FE0F, Lam+Alef, halfwidth katakana with a sound mark),
/// and ratatui then cuts it off at the edge, hiding its tail from a prompt that counts the row as
/// read. A grapheme wider than a whole row is never drawn by ratatui, so it is shown as escapes
/// instead. Spaces at a break stay on the row end and are not measured.
pub(super) fn wrap_to_width(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    wrap_words(line, width)
        .into_iter()
        .flat_map(|row| {
            let text = row.trim_end_matches(' ');
            let spaces = &row[text.len()..];
            let mut parts = split_graphemes(text, width);
            if let Some(last) = parts.last_mut() {
                last.push_str(spaces);
            }
            parts
        })
        .collect()
}

/// Cuts `line` into rows of at most `width` cells, grapheme by grapheme.
fn split_graphemes(line: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut row_width = 0;
    for grapheme in Span::raw(line).styled_graphemes(Style::default()) {
        let symbol = grapheme.symbol;
        let shown = if usize::from(symbol.cell_width()) > width {
            symbol
                .chars()
                .map(|ch| format!("\\u{{{:04X}}}", u32::from(ch)))
                .collect::<String>()
        } else {
            symbol.to_owned()
        };
        // Escapes are ASCII, one cell each; anything else is measured as a whole grapheme.
        let step = if shown == symbol {
            usize::from(symbol.cell_width())
        } else {
            shown.len()
        };
        if row_width > 0 && row_width + step > width {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        row.push_str(&shown);
        row_width += step;
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

pub(super) fn wrapped_lines(
    text: &str,
    width: u16,
    style: ratatui::style::Style,
) -> Vec<Line<'static>> {
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_to_width(logical, usize::from(width)))
        .map(|line| Line::styled(line, style))
        .collect()
}

/// Like [`wrapped_lines`], but every row, the first included, starts with [`DETAIL_INDENT`], so a
/// description or note hangs under its option's label.
pub(super) fn hanging_lines(
    text: &str,
    width: u16,
    style: ratatui::style::Style,
) -> Vec<Line<'static>> {
    let text_width = usize::from(width).saturating_sub(DETAIL_INDENT.len());
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_to_width(logical, text_width))
        .map(|row| Line::styled(format!("{DETAIL_INDENT}{row}"), style))
        .collect()
}
