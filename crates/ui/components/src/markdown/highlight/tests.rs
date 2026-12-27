use super::HighlightCache;
use crate::markdown::render;
use crate::theme::{UiTheme, colors, default_theme};
use miso_core::config::ThemeName;
use ratatui::style::{Color, Style};
use ratatui::text::Span;

const THEMES: [ThemeName; 5] = [
    ThemeName::Default,
    ThemeName::Catppuccin,
    ThemeName::Dracula,
    ThemeName::Gruvbox,
    ThemeName::Solarized,
];

/// The spans of the drawn rows, without gutters and padding.
fn spans(source: &str, theme: &UiTheme, cache: &mut HighlightCache) -> Vec<Vec<Span<'static>>> {
    render(source, theme, 0, cache)
        .iter()
        // A width of 0 neither wraps nor pads.
        .flat_map(|line| line.rows(0))
        .map(|row| {
            // The gutter is two characters, joined to the text where their styles match.
            let mut spans = row.spans;
            let mut gutter = 2;
            for span in &mut spans {
                let taken = span.content.chars().take(gutter).count();
                span.content = span.content.chars().skip(taken).collect::<String>().into();
                gutter -= taken;
            }
            spans.retain(|span| !span.content.is_empty());
            spans
        })
        .collect()
}

fn fresh(source: &str, theme: &UiTheme) -> Vec<Vec<Span<'static>>> {
    spans(source, theme, &mut HighlightCache::default())
}

fn colored(source: &str, theme: &UiTheme) -> bool {
    fresh(source, theme)
        .iter()
        .flatten()
        .any(|span| span.style != theme.item_card_body.patch(theme.pre_text))
}

fn fenced(info: &str, code: &str) -> String {
    format!("```{info}\n{code}\n```")
}

const RUST: &str = "fn main() {\n    let s = \"a\"; // note\n}";

#[test]
fn a_known_language_is_coloured_and_keeps_its_text() {
    let theme = default_theme();
    for info in ["rust", "rs", "RUST", "rust,ignore", "rust title=x"] {
        assert!(colored(&fenced(info, RUST), &theme), "{info:?}");
    }
    assert!(colored(&fenced("js title=x", "const a = 1;"), &theme));
    assert!(colored(&fenced("golang", "func f() {}"), &theme));
    let text = |spans: Vec<Vec<Span>>| {
        spans
            .iter()
            .map(|line| line.iter().map(|span| &*span.content).collect::<String>())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        text(fresh(&fenced("rust", RUST), &theme)),
        text(fresh(&fenced("", RUST), &theme))
    );
}

#[test]
fn code_of_no_known_language_draws_plain() {
    let theme = default_theme();
    for source in [
        fenced("", RUST),
        fenced("nosuchlang", RUST),
        fenced(",rust", RUST),
        "    fn main() {}".to_string(),
    ] {
        assert!(!colored(&source, &theme), "{source:?}");
    }
}

#[test]
fn code_past_a_limit_draws_plain() {
    // Plain text is a grammar with next to nothing to match, so a debug build gets through it, and
    // Solarized colours it unlike the text around it.
    let theme = colors(ThemeName::Solarized);
    let lines = format!("{}a", "\n".repeat(9_999));
    let bytes = format!("{}\n", "x".repeat(63)).repeat(1024);
    let bytes = bytes.trim_end();
    for (within, over) in [
        (lines.clone(), format!("\n{lines}")),
        (bytes.to_string(), format!("{bytes}\nx")),
    ] {
        let mut cache = HighlightCache::default();
        let plain = theme.item_card_body.patch(theme.pre_text);
        let colored = spans(&fenced("txt", &within), theme, &mut cache);
        assert!(colored.iter().flatten().any(|span| span.style != plain));
        assert_eq!(
            spans(&fenced("txt", &over), theme, &mut cache),
            fresh(&fenced("", &over), theme)
        );
    }
}

/// Each drawn character with its style.
fn styled(row: &[Span]) -> Vec<(char, Style)> {
    let chars = |span: &Span| {
        let style = span.style;
        span.content
            .chars()
            .map(move |c| (c, style))
            .collect::<Vec<_>>()
    };
    row.iter().flat_map(chars).collect()
}

#[test]
fn a_long_line_keeps_its_colour() {
    let theme = colors(ThemeName::Dracula);
    // A string that runs over several pieces, then a keyword.
    let text = "ab ".repeat(100);
    let long = format!("let s = \"{text}\"; let t = 1;");
    let rows = fresh(&fenced("rust", &format!("{long}\nfn a() {{}}")), theme);
    let short = fresh(
        &fenced("rust", "let s = \"ab\"; let t = 1;\nfn a() {}"),
        theme,
    );
    let (row, short_row) = (styled(&rows[0]), styled(&short[0]));
    let (start, end) = ("let s = \"".len(), "let s = \"".len() + text.len());
    assert_eq!(row.iter().map(|(c, _)| c).collect::<String>(), long);
    assert_eq!(row[..start], short_row[..start]);
    let string = short_row[start].1;
    assert!(row[start..end].iter().all(|(_, style)| *style == string));
    assert_eq!(row[end..], short_row[start + "ab".len()..]);
    assert_eq!(rows[1], short[1]);
}

#[test]
fn a_long_line_comment_keeps_its_colour() {
    let theme = colors(ThemeName::Dracula);
    let comment = format!("// {}end", "word ".repeat(40));
    let rows = fresh(&fenced("rust", &format!("{comment}\nfn a() {{}}")), theme);
    let short = fresh(&fenced("rust", "// word\nfn a() {}"), theme);
    let style = short[0][0].style;
    assert!(rows[0].iter().all(|span| span.style == style), "{rows:?}");
    assert_eq!(rows[1], short[1]);
}

#[test]
fn a_long_line_comment_does_not_leak_into_the_next_line() {
    let theme = colors(ThemeName::Dracula);
    let pad = "word ".repeat(30);
    for info in ["rust", "ts"] {
        let next = |comment: String| {
            let source = fenced(info, &format!("{comment}\nlet x = 1;\nlet y = 2;"));
            fresh(&source, theme).split_off(1)
        };
        let short = next("// word".to_string());
        for tail in ["a \"quoted and more", "don't stop", "see /* there"] {
            assert_eq!(next(format!("// {pad}{tail}")), short, "{info}: {tail}");
        }
    }
}

#[test]
fn a_line_of_one_piece_is_coloured_whole() {
    let theme = colors(ThemeName::Dracula);
    // Were it cut after its last space, the tail would no longer be a comment.
    let comment = format!("// {} end", "w".repeat(113));
    assert_eq!(comment.len(), 120);
    let rows = fresh(&fenced("rust", &comment), theme);
    let style = rows[0][0].style;
    assert!(rows[0].iter().all(|span| span.style == style), "{rows:?}");
}

#[test]
fn a_block_that_only_begins_like_a_kept_one_is_cut_as_its_own() {
    let theme = colors(ThemeName::Dracula).markdown.code_theme;
    // Both begin "aaaa ", where the first is cut and the second is not.
    let first = format!("aaaa {}", "x".repeat(116));
    let second = format!("aaaa {}", "b ".repeat(100));
    let mut cache = HighlightCache::default();
    cache.highlight(&first, "txt", theme);
    cache.sweep();
    assert_eq!(
        cache.highlight(&second, "txt", theme),
        HighlightCache::default().highlight(&second, "txt", theme)
    );
}

#[test]
fn each_theme_colours_code_in_its_own() {
    let source = fenced("rust", RUST);
    let mut seen: Vec<Vec<Style>> = Vec::new();
    for name in THEMES {
        let theme = colors(name);
        let styles: Vec<Style> = fresh(&source, theme)
            .iter()
            .flatten()
            .map(|span| span.style)
            .collect();
        assert!(colored(&source, theme), "{name:?}");
        assert!(!seen.contains(&styles), "{name:?}");
        for style in &styles {
            assert_eq!(style.bg, None, "{name:?}");
            let palette = !matches!(style.fg, Some(Color::Rgb(..)));
            assert_eq!(palette, name == ThemeName::Default, "{name:?}: {style:?}");
        }
        seen.push(styles);
    }
}

#[test]
fn a_growing_block_draws_as_a_fresh_one() {
    let theme = colors(ThemeName::Dracula);
    // Two alike and one that begins like them, then comments and strings left open across lines.
    let short = "```rust\nlet a = 1;\n```\n```rust\nlet a = 1;\n```\n\
                 ```rs\nlet a = 1;\n/* open\nstill */ let b = \"two\nlines\";\n```\n\
                 ```python\nlet a = 1\n\"\"\"doc\n\nend\"\"\"\n";
    // Lines cut into pieces: without spaces, with a wide character on the cut, a block that the
    // next begins like, up to the middle of its line, and with spaces. Apart from the above, and
    // Rust last, as the time this takes grows with the square of what is coloured.
    let long = format!(
        "```txt\n{}\n```\n```txt\n{wide}\n```\n```txt\n{wide} tail\n```\n\
         ```rust\nlet s = \"{}\"; let t = 1;\n// {}a \"quote and more\nlet u = 2;\n",
        "x".repeat(245),
        "word ".repeat(47),
        "word ".repeat(30),
        wide = format!("{}{}", "y".repeat(119), "é".repeat(8)),
    );
    for source in [short, &long] {
        let mut cache = HighlightCache::default();
        for end in (0..=source.len()).filter(|end| source.is_char_boundary(*end)) {
            let prefix = &source[..end];
            assert_eq!(
                spans(prefix, theme, &mut cache),
                fresh(prefix, theme),
                "{prefix:?}"
            );
            cache.sweep();
        }
    }
}

#[test]
fn coloured_code_holds_no_control_characters() {
    let source = "```rust\nlet\ta = \"\u{1b}[31mred\u{7}\";\r\n// \u{9b}2J\r\n```";
    for line in fresh(source, &default_theme()) {
        for span in line {
            assert!(!span.content.chars().any(char::is_control), "{span:?}");
        }
    }
}
