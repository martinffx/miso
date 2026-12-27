use crate::ui::components::text::{sanitize_terminal_text, wrap_words};
use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// Splits `line` into rows that break at words and are no wider than `width` as the terminal
/// draws them. [`wrap_words`] picks the breaks; each row is then re-measured the way ratatui
/// draws it: graphemes, each with its own cell width. A row measured any other way can be wider
/// than it looks (a base character plus U+FE0F, Lam+Alef, halfwidth katakana with a sound mark),
/// and ratatui then cuts it off at the edge, hiding its tail from a prompt that counts the row as
/// read. A grapheme wider than a whole row, or with no width, is never drawn by ratatui, so it is
/// shown as escapes instead. Spaces at a break stay on the row end and are not measured.
pub(in crate::ui::realm::components) fn wrap_to_width(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    wrap_words(line, width)
        .into_iter()
        .flat_map(|row| {
            let text = row.text.trim_end_matches(' ');
            let spaces = &row.text[text.len()..];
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
        let cells = usize::from(symbol.cell_width());
        let shown = if cells == 0 || cells > width {
            symbol
                .chars()
                .map(|ch| format!("\\u{{{:04X}}}", u32::from(ch)))
                .collect::<String>()
        } else {
            symbol.to_owned()
        };
        // Escapes are ASCII, one cell each; anything else is measured as a whole grapheme.
        let step = if shown == symbol { cells } else { shown.len() };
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

#[cfg(test)]
mod tests {
    use super::wrap_to_width;

    #[test]
    fn a_grapheme_with_no_width_is_shown_as_escapes() {
        assert_eq!(
            wrap_to_width("a\u{202e}b\u{200b}c", 40),
            ["a\\u{202E}b\\u{200B}c"]
        );
    }

    #[test]
    fn a_bidi_override_in_a_shell_command_is_shown() {
        assert_eq!(wrap_to_width("echo a\u{202e}b", 40), ["echo a\\u{202E}b"]);
    }

    #[test]
    fn a_joined_emoji_family_has_width_and_is_not_escaped() {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(wrap_to_width(family, 40), [family]);
    }

    #[test]
    fn ordinary_text_keeps_its_rows() {
        let thai = "\u{0E2A}\u{0E27}\u{0E31}\u{0E2A}\u{0E14}\u{0E35}";
        let hindi = "\u{0928}\u{092E}\u{0938}\u{094D}\u{0924}\u{0947}";
        for text in [
            "plain words here",
            "caf\u{e9} e\u{301}",
            "\u{1F600}x",
            thai,
            hindi,
        ] {
            assert_eq!(wrap_to_width(text, 40), [text], "{text:?}");
        }
        assert_eq!(wrap_to_width("ab cd ef", 5), ["ab cd", "ef"]);
    }
}
