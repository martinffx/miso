use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub use miso_core::text::one_line;
pub use miso_core::text::sanitize_terminal_text;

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

/// Text from a server, the model or a rule on one line: cleaned, with a newline shown as `\n`, so
/// it cannot draw a line that looks like another field, and hidden characters as escapes.
pub fn escaped_line(text: &str) -> String {
    approval_text(text).replace('\n', "\\n")
}

/// Text the user decides on: cleaned, with every character that draws nothing shown as an escape,
/// also one attached to a visible character, so nothing in it goes unseen. An emoji made of several
/// parts shows its joiners. A mark with no character to sit on would take no cell, so it shows as an
/// escape too.
pub fn approval_text(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for grapheme in sanitize_terminal_text(text).graphemes(true) {
        let unseen = draws_nothing(grapheme);
        for ch in grapheme.chars() {
            if unseen && ch != '\n' || is_ignorable(ch) {
                shown.push_str(&char_escape(ch));
            } else {
                shown.push(ch);
            }
        }
    }
    shown
}

/// Whether ratatui leaves `grapheme` out, as it takes no cell.
pub(crate) fn draws_nothing(grapheme: &str) -> bool {
    grapheme.chars().all(|ch| cells(ch) == 0)
}

/// `ch` as the escape that stands for it.
pub fn char_escape(ch: char) -> String {
    format!("\\u{{{:X}}}", u32::from(ch))
}

/// Whether `ch` moves what follows it: a control character, a line or paragraph separator or an
/// interlinear annotation mark.
pub fn moves_what_follows(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}')
}

/// Unicode's `Default_Ignorable_Code_Point`: joiners, variation selectors, bidirectional controls,
/// tags and fillers. Combining accents are not in it.
fn is_ignorable(ch: char) -> bool {
    matches!(
        ch,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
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

/// The terminal cells `ch` is drawn in. ratatui gives each halfwidth katakana sound mark a cell,
/// which its Unicode width of zero leaves out.
pub(crate) fn cells(ch: char) -> usize {
    match ch {
        '\u{ff9e}' | '\u{ff9f}' => 1,
        _ => ch.width().unwrap_or(0),
    }
}

/// The terminal cells `text` is drawn in: each grapheme's, as ratatui draws them in a
/// `Paragraph`. `Span::width` and `Line::width` leave the sound marks out.
pub fn width(text: &str) -> usize {
    let marks = |grapheme: &str| grapheme.matches(['\u{ff9e}', '\u{ff9f}']).count();
    text.graphemes(true)
        .map(|grapheme| grapheme.width() + marks(grapheme))
        .sum()
}

/// `text` cut to `room` cells, ending in `…` when anything was left out. It cuts between
/// graphemes, so a kana keeps its sound mark.
pub fn ellipsize(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.into();
    }
    if room == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    let span = ratatui::text::Span::raw(text);
    for grapheme in span.styled_graphemes(ratatui::style::Style::default()) {
        let next = width(grapheme.symbol);
        if used + next > room - 1 {
            break;
        }
        result.push_str(grapheme.symbol);
        used += next;
    }
    result.push('…');
    result
}

/// A row of wrapped text, with the part of its line it shows.
#[derive(Default)]
pub struct WrappedRow {
    pub text: String,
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
pub fn wrap_words(line: &str, width: usize) -> Vec<WrappedRow> {
    let max = width.max(1);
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
    fn hidden_characters_are_escapes_and_accents_are_not() {
        for (text, shown) in [
            ("rm\u{200d} x", "rm\\u{200D} x"),
            ("a\u{fe0f}", "a\\u{FE0F}"),
            ("a\u{e0072}\u{e006d}", "a\\u{E0072}\\u{E006D}"),
            ("a\u{202e}b\u{34f}", "a\\u{202E}b\\u{34F}"),
            ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\\u{200D}\u{1f4bb}"),
            (
                "cafe\u{301} ñ 日本 \u{1f980}",
                "cafe\u{301} ñ 日本 \u{1f980}",
            ),
        ] {
            assert_eq!(approval_text(text), shown);
            assert_eq!(escaped_line(text), shown);
        }
    }

    #[test]
    fn a_character_that_takes_no_cell_is_an_escape() {
        for (text, shown) in [
            ("\u{301}a", "\\u{301}a"),
            ("a\n\u{300}\u{301}b", "a\n\\u{300}\\u{301}b"),
            ("\u{1161}", "\\u{1161}"),
            ("\u{e34}", "\\u{E34}"),
        ] {
            assert_eq!(approval_text(text), shown, "{text:?}");
        }
        // Hangul composed and decomposed, accents, kana marks, Indic, Thai and Arabic.
        for text in [
            "\u{d55c}\u{ae00} \u{1112}\u{1161}\u{11ab}",
            "cafe\u{301} a\u{300}\u{301}",
            "\u{304b}\u{3099} \u{ff76}\u{ff9e} \u{ff9e}",
            "\u{915}\u{94d}\u{937}\u{93f}",
            "\u{e01}\u{e34}\u{e49} \u{e01}\u{e33}",
            "\u{628}\u{650} \u{644}\u{627}",
        ] {
            assert_eq!(approval_text(text), text);
        }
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
