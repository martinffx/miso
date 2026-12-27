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
    let line = "x".repeat(4 * 1024);
    let lines = format!("{}a", "\n".repeat(9_999));
    let bytes = format!("{}\n", "x".repeat(1023)).repeat(512);
    let bytes = bytes.trim_end();
    for (within, over) in [
        (line.clone(), format!("{line} ")),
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
    let source = "```rust\nlet a = 1;\n```\n```rust\nlet a = 1;\n```\n\
                  ```rs\nlet a = 1;\n/* open\nstill */ let b = \"two\nlines\";\n```\n\
                  ```python\nlet a = 1\n\"\"\"doc\n\nend\"\"\"\n";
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

#[test]
fn coloured_code_holds_no_control_characters() {
    let source = "```rust\nlet\ta = \"\u{1b}[31mred\u{7}\";\r\n// \u{9b}2J\r\n```";
    for line in fresh(source, &default_theme()) {
        for span in line {
            assert!(!span.content.chars().any(char::is_control), "{span:?}");
        }
    }
}
