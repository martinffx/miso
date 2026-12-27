use super::*;
use ratatui::style::{Color, Stylize};

const PLAIN: Style = Style::new();

fn styled(
    first: &'static str,
    rest: &'static str,
    text: &[Span<'static>],
    wrap: Wrap,
) -> LogicalLine {
    let content = Content::Styled {
        first: vec![Span::raw(first)],
        rest: vec![Span::raw(rest)],
        text: text.to_vec(),
        wrap,
    };
    LogicalLine::new(content, Fill::None)
}

/// Each row's spans and the source it shows.
fn drawn(line: &LogicalLine, width: u16) -> Vec<(Vec<Span<'static>>, Range<usize>)> {
    line.mapped_rows(width)
        .into_iter()
        .map(|row| (row.line.spans, row.source))
        .collect()
}

#[test]
fn styles_survive_a_wrap_in_mid_span() {
    let text = [Span::raw("one "), "two three".bold(), Span::raw(" four")];

    let words = styled("- ", "  ", &text, Wrap::Word);
    assert_eq!(words.source(), "one two three four");
    assert_eq!(
        drawn(&words, 12),
        [
            (vec![Span::raw("- one "), "two ".bold()], 0..8),
            (vec![Span::raw("  "), "three".bold(), Span::raw(" ")], 8..14),
            (vec![Span::raw("  four")], 14..18),
        ]
    );

    let characters = styled("- ", "  ", &text, Wrap::Character);
    assert_eq!(
        drawn(&characters, 9),
        [
            (vec![Span::raw("- one "), "tw".bold()], 0..6),
            (vec![Span::raw("  "), "o thre".bold()], 6..12),
            (
                vec![Span::raw("  "), "e".bold(), Span::raw(" four")],
                12..18
            ),
        ]
    );
}

#[test]
fn the_first_and_continuation_prefixes_may_differ_in_width() {
    let text = [Span::raw("ab cd "), "ef gh ij".italic()];
    let shown = |first, rest| {
        styled(first, rest, &text, Wrap::Word)
            .mapped_rows(10)
            .into_iter()
            .map(|row| (row.line.to_string(), row.gutter_width, row.source))
            .collect::<Vec<_>>()
    };

    // A wide first prefix leaves three cells, then seven.
    assert_eq!(
        shown("12345 ", "  "),
        [
            ("12345 ab ".to_string(), 6, 0..3),
            ("  cd ef ".to_string(), 2, 3..9),
            ("  gh ij".to_string(), 2, 9..14),
        ]
    );
    // And the other way round.
    assert_eq!(
        shown("", "12345 "),
        [
            ("ab cd ef ".to_string(), 0, 0..9),
            ("12345 gh ".to_string(), 6, 9..12),
            ("12345 ij".to_string(), 6, 12..14),
        ]
    );
}

#[test]
fn wide_and_zero_width_characters_keep_their_offsets() {
    // e + U+0301 is one cell and three bytes; 日 and 本 are two cells and three bytes each.
    let text = ["e\u{301}日".bold(), Span::raw("本x")];
    assert_eq!(
        drawn(&styled("> ", "> ", &text, Wrap::Character), 6),
        [
            (vec![Span::raw("> "), "e\u{301}日".bold()], 0..6),
            (vec![Span::raw("> 本x")], 6..10),
        ]
    );

    // The space after "ab" is dropped, and the zero-width space past it joins the full row in its
    // own style, outside the row's source.
    let text = [Span::raw("ab "), "\u{200b}".red(), Span::raw(" cd")];
    assert_eq!(
        drawn(&styled("> ", "> ", &text, Wrap::Word), 5),
        [
            (vec![Span::raw("> ab"), "\u{200b}".red()], 0..2),
            (vec![Span::raw("> cd")], 7..9),
        ]
    );
}

#[test]
fn one_style_draws_as_content_text_does() {
    let texts = [
        "",
        "   ",
        "plain words to wrap",
        "  leading and    inner   spaces   ",
        "a-word-much-wider-than-any-row and more",
        "user text 日本語 e\u{301} 👨‍👩‍👧👨‍👩‍👧",
        "ab \u{200b} cd \u{200b}\u{200b} e",
    ];
    let style = Style::new().fg(Color::Red);
    let fills = [
        Fill::None,
        Fill::After(PLAIN),
        Fill::Row(PLAIN.bg(Color::Blue)),
    ];
    for text in texts {
        for wrap in [Wrap::Word, Wrap::Character] {
            for fill in fills {
                for (gutter, shows_gutter) in [("", true), ("> ", true), ("⏺ ", false)] {
                    let plain = LogicalLine::new(
                        Content::Text {
                            gutter,
                            shows_gutter,
                            text: text.to_string(),
                            style,
                            wrap,
                        },
                        fill,
                    );
                    let indent = " ".repeat(display_width(gutter));
                    let first = if shows_gutter { gutter } else { &indent };
                    let spans = LogicalLine::new(
                        Content::Styled {
                            first: vec![Span::styled(first.to_string(), style)],
                            rest: vec![Span::styled(indent.clone(), style)],
                            text: vec![Span::styled(text, style)],
                            wrap,
                        },
                        fill,
                    );
                    assert_eq!(spans.source(), plain.source());
                    for width in 0..=80 {
                        let rows = |line: &LogicalLine| {
                            line.mapped_rows(width)
                                .into_iter()
                                .map(|row| (row.line, row.gutter_width, row.source))
                                .collect::<Vec<_>>()
                        };
                        assert_eq!(rows(&spans), rows(&plain), "{text:?} at {width}");
                    }
                }
            }
        }
    }
}
