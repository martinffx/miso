use std::ops::Range;

/// Terminal rows `lines` take when drawn word-wrapped in `width` columns, exactly as a
/// `Paragraph` with `Wrap { trim: false }` lays them out (so wide characters and word breaks are
/// counted, unlike a character count).
pub fn wrapped_rows(lines: &[ratatui::text::Line<'static>], width: u16) -> u16 {
    if lines.is_empty() {
        return 0;
    }
    let rows = ratatui::widgets::Paragraph::new(ratatui::text::Text::from(lines.to_vec()))
        .wrap(ratatui::widgets::Wrap { trim: false })
        .line_count(width.max(1));
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// Return text that is safe to render into a terminal as plain text.
///
/// LLM/provider output is untrusted display data. Strip terminal escape/control
/// sequences rather than letting them reach the terminal emulator.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut column = 0usize;

    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            strip_escape_sequence(&mut chars);
            continue;
        }

        if ch == '\n' {
            output.push(ch);
            column = 0;
        } else if ch == '\t' {
            let spaces = 4 - (column % 4);
            output.push_str(&" ".repeat(spaces));
            column += spaces;
        } else if !ch.is_control() {
            output.push(ch);
            column += if ch.is_ascii() {
                1
            } else {
                unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
            };
        }
    }

    output
}

/// `text` as one safe line: no escapes, controls or line breaks.
///
/// Sanitizing expands tabs and drops the other control characters, so only `\n` can remain.
pub(crate) fn one_line(text: &str) -> String {
    sanitize_terminal_text(text).replace('\n', " ")
}

/// Text from a server, the model or a rule on one line: cleaned, with a newline shown as `\n`, so
/// it cannot draw a line that looks like another field.
pub(crate) fn escaped_line(text: &str) -> String {
    sanitize_terminal_text(text).replace('\n', "\\n")
}

/// Text that has been sanitized for terminal display.
///
/// `SafeText` is a type-level guarantee that the contained string has no
/// terminal escape or control sequences. The only way to construct it is
/// through [`SafeText::from_raw`] (which sanitizes) or [`SafeText::new`]
/// (which requires the caller to provide already-sanitized text).
///
/// Components that render to a terminal should accept `SafeText` instead of
/// raw `String` so that unsafe strings cannot be passed accidentally.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SafeText(String);

impl SafeText {
    /// Sanitize untrusted input and wrap the result.
    pub fn from_raw(input: &str) -> Self {
        Self(sanitize_terminal_text(input))
    }

    /// Wrap text that is already known to be safe (e.g., internal literals).
    pub const fn new_unchecked(text: String) -> Self {
        Self(text)
    }

    /// Borrow the underlying safe string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Take ownership of the underlying safe string.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl From<SafeText> for String {
    fn from(value: SafeText) -> Self {
        value.0
    }
}

impl AsRef<str> for SafeText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn strip_escape_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => strip_until_csi_final(chars),
        Some(']') => strip_until_osc_terminator(chars),
        Some(_) | None => {}
    }
}

fn strip_until_csi_final(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for ch in chars.by_ref() {
        if ('\u{40}'..='\u{7e}').contains(&ch) {
            break;
        }
    }
}

fn strip_until_osc_terminator(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(ch) = chars.next() {
        if ch == '\u{7}' {
            break;
        }
        if ch == '\u{1b}' && chars.next_if_eq(&'\\').is_some() {
            break;
        }
    }
}

/// A row of wrapped text, with the part of its line it shows.
#[derive(Default)]
pub(crate) struct WrappedRow {
    pub(crate) text: String,
    /// The bytes of the line this row shows. It ends at the first space dropped inside the row;
    /// what follows has no width.
    pub(crate) source: Range<usize>,
}

impl WrappedRow {
    /// Adds `part`, which starts at byte `at` of the line.
    pub(crate) fn push(&mut self, part: &str, at: usize) {
        if self.text.is_empty() {
            self.source = at..at;
        }
        if at == self.source.end {
            self.source.end += part.len();
        }
        self.text.push_str(part);
    }
}

/// Rows of at most `width` cells, broken after a run of spaces so words stay whole.
///
/// No row is wider than `width`: spaces at a break that do not fit are dropped (a row wider than the
/// terminal would wrap on screen and break the row counts), and a word wider than a row is split by
/// display width. Every other character is kept, in order.
pub(crate) fn wrap_words(line: &str, width: usize) -> Vec<WrappedRow> {
    use unicode_width::UnicodeWidthChar;
    let max = width.max(1);
    let cells = |ch: char| ch.width().unwrap_or(0);
    let mut rows = Vec::new();
    let mut row = WrappedRow::default();
    let mut row_width = 0;
    let mut rest = line;
    while !rest.is_empty() {
        let at = line.len() - rest.len();
        let word_end = rest.find(' ').unwrap_or(rest.len());
        let token_end = rest[word_end..]
            .find(|ch: char| ch != ' ')
            .map_or(rest.len(), |offset| word_end + offset);
        let (word, spaces) = (&rest[..word_end], &rest[word_end..token_end]);
        rest = &rest[token_end..];
        let word_width: usize = word.chars().map(cells).sum();
        if row_width > 0 && row_width + word_width > max {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        for (offset, ch) in word.char_indices() {
            if row_width > 0 && row_width + cells(ch) > max {
                rows.push(std::mem::take(&mut row));
                row_width = 0;
            }
            row.push(&word[offset..offset + ch.len_utf8()], at + offset);
            row_width += cells(ch);
        }
        let room = max.saturating_sub(row_width).min(spaces.len());
        row.push(&spaces[..room], at + word_end);
        row_width += room;
    }
    rows.push(row);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapped(line: &str, width: usize) -> Vec<String> {
        wrap_words(line, width)
            .into_iter()
            .map(|row| row.text)
            .collect()
    }

    #[test]
    fn untrusted_text_is_one_safe_line() {
        assert_eq!(one_line("a\x1b[31mb\nc\td"), "ab c   d");
        assert_eq!(escaped_line("a\x1b[31mb\nc\td"), "ab\\nc   d");
    }

    #[test]
    fn strips_csi_sequences() {
        assert_eq!(
            sanitize_terminal_text("hello\u{1b}[31mred\u{1b}[0m"),
            "hellored"
        );
    }

    #[test]
    fn strips_osc_sequences() {
        assert_eq!(sanitize_terminal_text("a\u{1b}]52;c;AAAA\u{7}b"), "ab");
    }

    #[test]
    fn preserves_plain_whitespace() {
        assert_eq!(sanitize_terminal_text("a\n\tb\u{0}c"), "a\n    bc");
        assert_eq!(sanitize_terminal_text("ab\tc"), "ab  c");
    }

    #[test]
    fn safe_text_from_raw_sanitizes() {
        let safe = SafeText::from_raw("hello\u{1b}[31mred");
        assert_eq!(safe.as_str(), "hellored");
    }

    #[test]
    fn safe_text_from_safe_input_preserves_literal() {
        let safe = SafeText::new_unchecked("safe literal".to_string());
        assert_eq!(safe.as_str(), "safe literal");
    }

    #[test]
    fn safe_text_converts_to_string() {
        let safe = SafeText::from_raw("hi");
        let s: String = safe.into();
        assert_eq!(s, "hi");
    }

    #[test]
    fn safe_text_implements_as_ref_str() {
        let safe = SafeText::from_raw("hello");
        let borrowed: &str = safe.as_ref();
        assert_eq!(borrowed, "hello");
    }

    #[test]
    fn wrapped_rows_count_word_breaks_and_wide_characters() {
        use ratatui::text::Line;

        let lines = |text: &str| vec![Line::from(text.to_owned())];
        assert_eq!(wrapped_rows(&[], 10), 0);
        assert_eq!(wrapped_rows(&lines("short"), 10), 1);
        // 20 characters would fit in 2 rows of 10, but each 6-letter word needs its own row.
        assert_eq!(wrapped_rows(&lines("abcdef ghijkl mnopqr"), 10), 3);
        // Each of these characters is two cells wide: 10 characters need 20 cells.
        assert_eq!(wrapped_rows(&lines("日本語日本語日本語日"), 10), 2);
        assert_eq!(wrapped_rows(&[Line::from("a"), Line::from("b")], 10), 2);
    }

    #[test]
    fn wrap_words_breaks_between_words_and_drops_only_spaces_at_a_break() {
        let text = "When should a Shell Call run without asking for consent this time?";
        let rows = wrapped(text, 30);
        assert_eq!(
            rows,
            [
                "When should a Shell Call run ",
                "without asking for consent ",
                "this time?"
            ]
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 30));
        assert_eq!(rows.concat().replace(' ', ""), text.replace(' ', ""));
    }

    #[test]
    fn wrap_words_splits_a_word_wider_than_the_row() {
        assert_eq!(
            wrapped(&"x".repeat(25), 10),
            ["xxxxxxxxxx", "xxxxxxxxxx", "xxxxx"]
        );
    }

    #[test]
    fn wrap_words_measures_wide_characters_in_cells() {
        assert_eq!(wrapped("日本語 ab", 4), ["日本", "語 ", "ab"]);
    }

    #[test]
    fn wrap_words_of_nothing_is_one_empty_row() {
        assert_eq!(wrapped("", 5), [""]);
    }
}
