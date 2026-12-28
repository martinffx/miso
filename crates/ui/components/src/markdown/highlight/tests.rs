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
    // A string far longer than an open line is parsed for, then a keyword.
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
fn an_open_line_of_120_bytes_is_coloured_whole() {
    let theme = colors(ThemeName::Dracula);
    // Were it cut after its last space, the tail would no longer be a comment.
    let comment = format!("// {} end", "w".repeat(113));
    assert_eq!(comment.len(), 120);
    let rows = fresh(&fenced("rust", &comment), theme);
    let style = rows[0][0].style;
    assert!(rows[0].iter().all(|span| span.style == style), "{rows:?}");
}

#[test]
fn a_block_that_only_begins_like_a_kept_one_is_coloured_as_its_own() {
    let theme = colors(ThemeName::Dracula).markdown.code_theme;
    // Both begin "aaaa ".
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

/// Asserts that a block holding `long` colours the lines after it as one holding `short` does,
/// which every parser reads whole.
fn leaves_the_lines_below(info: &str, before: &str, long: &str, short: &str, after: &str) {
    assert!(long.len() > 120, "{long}");
    let theme = colors(ThemeName::Dracula);
    let below = |line: &str| {
        let source = fenced(info, &format!("{before}{line}\n{after}"));
        let rows = fresh(&source, theme);
        rows[rows.len() - after.lines().count()..].to_vec()
    };
    assert_eq!(below(long), below(short), "{info}: {long}");
}

#[test]
fn a_long_line_does_not_miscolour_the_lines_below_it() {
    leaves_the_lines_below(
        "ts",
        "function load() {\n",
        "  throw new Error(\"The configuration file could not be read, so the defaults are used \
         instead; check that the file exists and try again\");",
        "  throw new Error(\"no\");",
        "  const a = 1;\n  return a;\n}",
    );
    leaves_the_lines_below(
        "json",
        "{\n  \"scripts\": {\n",
        "    \"lint\": \"eslint --max-warnings 0 --report-unused-disable-directives --cache \
         --format stylish src/lib/*.ts src/components/*.tsx\",",
        "    \"lint\": \"eslint\",",
        "    \"test\": \"vitest\"\n  },\n  \"private\": true\n}",
    );
    leaves_the_lines_below(
        "cs",
        "",
        "client.DefaultRequestHeaders.Add(\"Accept\", \"text/html,application/xhtml+xml,\
         application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8\");",
        "client.DefaultRequestHeaders.Add(\"Accept\", \"text/html\");",
        "var a = 1;\nreturn a;",
    );
    leaves_the_lines_below(
        "yaml",
        "steps:\n  - run: |\n",
        &format!("      echo {}done", "\"$HOME\" and ".repeat(12)),
        "      echo done",
        "  - name: test\n    shell: bash",
    );
    let terms = "ready && ".repeat(16);
    leaves_the_lines_below(
        "rust",
        "",
        &format!("if {terms}ready {{"),
        "if ready {",
        "    let a = 1;\n}",
    );
    leaves_the_lines_below(
        "rust",
        "",
        &format!("let a = 1; // {terms}\nlet b = \"{terms}\"; /*"),
        "/*",
        "still */ let c = \"two\";",
    );
}

#[test]
fn a_line_past_a_limit_leaves_the_lines_below_as_if_it_were_not_there() {
    let theme = colors(ThemeName::Dracula);
    let after = "let a = \"b\"; // c";
    let short = fresh(&fenced("rust", after), theme);
    for long in [
        format!("/* {}", "word ".repeat(110)),
        format!("let s = \"{} {}", "ab ".repeat(40), "x".repeat(65)),
    ] {
        let rows = fresh(&fenced("rust", &format!("{long}\n{after}")), theme);
        assert_eq!(rows[1..], short, "{long}");
    }
}

/// Whether the `let` that ends `line` is coloured as the one that starts it.
fn parsed_to_its_end(line: &str) -> bool {
    let source = format!("```rust\n{line}");
    let row = styled(&fresh(&source, colors(ThemeName::Dracula))[0]);
    row[row.len() - "let".len()].1 == row[0].1
}

#[test]
fn a_line_is_coloured_whole_when_it_ends_and_not_before() {
    let line = format!("let a = 1; {}let", "ab ".repeat(50));
    assert!(!parsed_to_its_end(&line));
    assert!(parsed_to_its_end(&format!("{line}\n")));
    // The rest of the open line takes the colour of the last thing parsed.
    let theme = colors(ThemeName::Dracula);
    let rows = fresh(&format!("```rust\nlet s = \"{}", "ab ".repeat(50)), theme);
    assert_eq!(
        rows[0].last().unwrap().style,
        fresh("```rust\n\"a", theme)[0][0].style
    );
    assert!(rows[0].last().unwrap().content.len() > 40, "{rows:?}");
}

#[test]
fn a_finished_line_is_parsed_whole_up_to_its_limits() {
    let of_bytes = |bytes: usize| {
        let pad = "ab ".repeat(200);
        format!("let a = 1; {}let\n", &pad[..bytes - "let a = 1; let".len()])
    };
    assert!(parsed_to_its_end(&of_bytes(512)));
    assert!(!parsed_to_its_end(&of_bytes(513)));
    let with_run = |run: usize| {
        let pad = "ab ".repeat(40);
        format!("let a = 1; {pad}{} let\n", "x".repeat(run))
    };
    assert!(parsed_to_its_end(&with_run(64)));
    assert!(!parsed_to_its_end(&with_run(65)));
    // Indentation is no run.
    assert!(parsed_to_its_end(&format!(
        "{}{}",
        " ".repeat(100),
        of_bytes(100)
    )));
}

#[test]
fn no_limit_loses_text_or_splits_a_colour() {
    let theme = colors(ThemeName::Dracula).markdown.code_theme;
    for limit in [120, 512] {
        for (filler, wide) in [("a", "é"), ("a ", "漢"), ("ab ", "🦀"), (" ", "é")] {
            for before in limit - 5..=limit + 1 {
                let pad = filler.repeat(before);
                let line = format!("{}{}tail", &pad[..before], wide.repeat(3));
                for code in [line.clone(), format!("{line}\n{line}")] {
                    let lines = HighlightCache::default()
                        .highlight(&code, "txt", theme)
                        .unwrap();
                    assert!(lines.iter().all(|spans| spans.len() == 1), "{lines:?}");
                    let text: Vec<&str> = lines.iter().map(|spans| &*spans[0].content).collect();
                    assert_eq!(text, code.lines().collect::<Vec<_>>());
                }
            }
        }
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
    let short = "```rust\nlet a = 1;\n```\n```rust\nlet a = 1;\n```\n\
                 ```rs\nlet a = 1;\n/* open\nstill */ let b = \"two\nlines\";\n```\n\
                 ```python\nlet a = 1\n\"\"\"doc\n\nend\"\"\"\n";
    // Lines past what is parsed while open and once ended: without spaces, with a wide character
    // on the limit, a block that the next begins like, up to the middle of its line, strings and
    // comments left open, and one past both limits. Apart from the above, and Rust last, as the
    // time this takes grows with the square of what is coloured.
    let long = format!(
        "```txt\n{}\n```\n```txt\n{wide}\n```\n```txt\n{wide} tail\n```\n\
         ```txt\n{}\nshort\n```\n\
         ```rust\nlet s = \"{}\"; let t = 1;\n// {}a \"quote and more\nlet u = \"{}\nstill\"; /*\n\
         done */ let v = 2;\n",
        "x".repeat(245),
        "word ".repeat(110),
        "word ".repeat(30),
        "word ".repeat(25),
        "y".repeat(130),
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
