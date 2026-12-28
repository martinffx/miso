use super::copy::{SelectedLine, plain_text};
use super::{HighlightCache, inline, render};
use crate::projection::{Content, Fill, LogicalLine, Wrap};
use crate::theme::{UiTheme, colors, default_theme};
use miso_core::config::ThemeName;
use ratatui::style::Style;
use ratatui::text::Line;

mod definitions;

/// The drawn rows of `source` at `width`, without their padding.
fn drawn_at(source: &str, width: u16) -> Vec<String> {
    render(
        source,
        &default_theme(),
        width,
        &mut HighlightCache::default(),
    )
    .iter()
    .flat_map(|line| line.rows(width))
    .map(|row| row.to_string().trim_end().to_string())
    .collect()
}

fn drawn(source: &str) -> Vec<String> {
    drawn_at(source, 80)
}

fn sources(source: &str) -> Vec<String> {
    render(source, &default_theme(), 80, &mut HighlightCache::default())
        .iter()
        .map(|line| line.source().into_owned())
        .collect()
}

/// The style of the drawn span that holds `text`, in `theme`.
fn style_of(source: &str, text: &str, theme: &UiTheme) -> Style {
    render(source, theme, 80, &mut HighlightCache::default())
        .iter()
        .flat_map(|line| line.rows(80))
        .flat_map(|row| row.spans)
        .find(|span| span.content.contains(text))
        .unwrap_or_else(|| panic!("no span holds {text:?}"))
        .style
}

/// Checks that `text` is drawn as `style` over the answer's own, in every theme.
fn assert_styled(source: &str, text: &str, style: impl Fn(&UiTheme) -> Style) {
    for name in [
        ThemeName::Default,
        ThemeName::Catppuccin,
        ThemeName::Dracula,
        ThemeName::Gruvbox,
        ThemeName::Solarized,
    ] {
        let theme = colors(name);
        assert_eq!(
            style_of(source, text, theme),
            theme.item_card_body.patch(style(theme)),
            "{source:?} in {name:?}"
        );
    }
}

#[test]
fn plain_prose_draws_as_a_plain_answer_does() {
    let theme = default_theme();
    let text = "A first paragraph that is long enough to wrap twice.\nIts second line.";
    let plain = |text: &str, shows_gutter| {
        let content = Content::Text {
            gutter: "⏺ ",
            shows_gutter,
            text: text.to_string(),
            style: theme.item_card_body,
            wrap: Wrap::Word,
        };
        LogicalLine::new(content, Fill::After(Style::default()))
    };
    let blank = LogicalLine::new(
        Content::Spans {
            prefix: Vec::new(),
            text: Vec::new(),
        },
        Fill::After(Style::default()),
    );
    let (first, second) = text.split_once('\n').expect("two lines");
    let expected = [
        plain(first, true),
        plain(second, false),
        blank,
        plain("Last.", false),
    ];
    let answer = render(
        &format!("{text}\n\nLast.\n\n"),
        &theme,
        80,
        &mut HighlightCache::default(),
    );

    for width in 0..=80 {
        let rows = |lines: &[LogicalLine]| -> Vec<Line<'static>> {
            lines.iter().flat_map(|line| line.rows(width)).collect()
        };
        assert_eq!(rows(&answer), rows(&expected), "at {width}");
    }
}

#[test]
fn headings_keep_their_markers_and_stand_apart() {
    assert_eq!(
        drawn("# One\ntext\n### Three"),
        ["⏺ # One", "", "  text", "", "  ### Three"]
    );
    for level in 1..=6 {
        let source = format!("{} Title", "#".repeat(level));
        assert_styled(&source, "Title", |theme| theme.markdown.headings[level - 1]);
    }
}

#[test]
fn emphasis_strong_and_strikethrough_drop_their_delimiters() {
    assert_eq!(drawn("*a* **b** ~~c~~"), ["⏺ a b c"]);
    assert_styled("x *word*", "word", |theme| theme.markdown.emphasis);
    assert_styled("x **word**", "word", |theme| theme.markdown.strong);
    assert_styled("x ~~word~~", "word", |theme| theme.markdown.strikethrough);
    assert_styled("x ***word***", "word", |theme| {
        theme.markdown.emphasis.patch(theme.markdown.strong)
    });
}

#[test]
fn inline_code_keeps_what_is_literal() {
    assert_eq!(
        drawn(r"`value ** 2 <!-- x -->` \*"),
        ["⏺ value ** 2 <!-- x --> *"]
    );
    assert_styled("x `word`", "word", |theme| theme.markdown.code);
}

#[test]
fn list_markers_are_source_and_indents_are_not() {
    let source = "1. Stop\n2. Restart\n   - now\n   - later";
    assert_eq!(
        sources(source),
        ["1. Stop", "2. Restart", "• now", "• later"]
    );
    assert_eq!(
        drawn(source),
        ["⏺ 1. Stop", "  2. Restart", "      • now", "      • later"]
    );
    assert_styled("1. a", "1. ", |theme| theme.markdown.ordered_marker);
    assert_eq!(
        drawn_at("- alpha beta gamma\n\n9. x\n10. y", 12),
        [
            "⏺ • alpha",
            "    beta",
            "    gamma",
            "",
            "  9. x",
            "  10. y"
        ]
    );
}

#[test]
fn an_item_after_one_of_several_lines_stands_apart() {
    assert_eq!(
        drawn("- a\n\n  more\n- b\n- c"),
        ["⏺ • a", "", "    more", "", "  • b", "  • c"]
    );
}

#[test]
fn quotes_draw_a_bar_that_is_not_source() {
    let source = "> said\n> again\n>\n> more";
    assert_eq!(drawn(source), ["⏺ > said", "  > again", "  >", "  > more"]);
    assert_eq!(sources(source), ["said", "again", "", "more"]);
    assert_eq!(drawn_at("> alpha beta", 11), ["⏺ > alpha", "  > beta"]);
    assert_styled("> word", "word", |theme| theme.markdown.quote);
}

#[test]
fn a_blank_line_in_a_quote_keeps_the_items_indent() {
    assert_eq!(
        drawn("- a\n\n  > q\n  >\n  > r"),
        ["⏺ • a", "", "    > q", "    >", "    > r"]
    );
}

#[test]
fn a_rule_stands_alone() {
    assert_eq!(drawn("a\n\n---\nb"), ["⏺ a", "", "  ———", "", "  b"]);
}

#[test]
fn links_show_their_url_once() {
    assert_eq!(
        drawn("[docs](https://a.dev) <https://b.dev> <c@d.dev> [](https://e.dev)"),
        ["⏺ docs (https://a.dev) https://b.dev c@d.dev https://e.dev"]
    );
    assert_styled("[docs](https://a.dev)", "docs", |theme| theme.markdown.link);
    assert_styled("[docs](https://a.dev)", "a.dev", |theme| {
        theme.markdown.link
    });
}

#[test]
fn a_link_in_a_link_label_keeps_both_addresses() {
    assert_eq!(
        drawn("[see <https://a.dev>](https://b.dev)"),
        ["⏺ see https://a.dev (https://b.dev)"]
    );
}

#[test]
fn an_image_shows_its_alt_text() {
    assert_eq!(drawn("![a cat](cat.png)"), ["⏺ a cat"]);
}

#[test]
fn code_blocks_keep_their_indentation_without_fences() {
    assert_eq!(
        drawn("run:\n```rust\nfn a() {\n    b();\n\n}\n```\ndone"),
        [
            "⏺ run:",
            "",
            "  fn a() {",
            "      b();",
            "",
            "  }",
            "",
            "  done"
        ]
    );
    assert_eq!(drawn_at("```\nabcdefgh\n```", 8), ["⏺ abcde", "  fgh"]);
    assert_eq!(drawn("    indented"), ["⏺     indented"]);
    assert_styled("```\nword\n```", "word", |theme| theme.pre_text);
}

#[test]
fn lists_quotes_and_code_nest_in_each_other() {
    assert_eq!(
        drawn("> - item\n>\n>   ```\n>   code\n>   ```\n> - > inner\n>   > more"),
        [
            "⏺ > • item",
            "  >",
            "  >   code",
            "  >",
            "  > • > inner",
            "  >   > more",
        ]
    );
    assert_eq!(
        drawn("- ```\n  x\n  ```\n- - y"),
        ["⏺ • x", "  •", "      • y"]
    );
}

#[test]
fn comments_are_hidden_and_other_tags_literal() {
    assert_eq!(
        drawn("`Vec<String>` Vec<String>"),
        ["⏺ Vec<String> Vec<String>"]
    );
    assert_eq!(
        drawn("a\n\n<!-- -->\n\nb <!-- c --> d\n\n<!--\ne\n--> f\n\n<!-- g"),
        ["⏺ a", "", "  b  d", "", "   f"]
    );
    assert_eq!(
        drawn("<div>\n<!-- x -->\n  <b>y</b>\n</div>"),
        ["⏺ <div>", "    <b>y</b>", "  </div>"]
    );
    assert_eq!(drawn("<!-- only -->"), Vec::<String>::new());
    assert_eq!(drawn("a\n\n> <!-- x -->"), ["⏺ a"]);
}

#[test]
fn control_characters_never_reach_a_line() {
    let source = "\u{1b}[31mred &#27;[31mred `x\u{7}` &#x9b;2J\n\n\
                  [l](https://a.dev/&#27;[31m)\na&#10;b\n\n<b>\u{1b}]0;t\u{7}</b>";
    assert_eq!(
        drawn(source),
        [
            "⏺ red red x 2J",
            "",
            "  l (https://a.dev/)",
            "  a",
            "  b",
            "",
            "  <b></b>",
        ]
    );
    assert!(
        sources(source)
            .iter()
            .all(|line| !line.chars().any(char::is_control))
    );
}

#[test]
fn unfinished_constructs_draw() {
    assert_eq!(drawn("**bold"), ["⏺ **bold"]);
    assert_eq!(drawn("```rust\nlet a"), ["⏺ let a"]);
    assert_eq!(drawn("[docs](https://a"), ["⏺ [docs](https://a"]);
    assert_eq!(drawn("2. "), ["⏺ 2."]);
}

#[test]
fn every_prefix_of_an_answer_draws_at_every_width() {
    let answer = "# T 日本語\n\nText **b** *i* `c` [l](https://a.dev) Vec<String> &amp; <!-- x -->\n\n\
                  1. one\n   - two\n     > three\n\n> ```rust\n> fn a() {}\n> ```\n\n---\n\
                  <div>\n</div>\n\n| a | b |\n|---|---|\n\n    code\\\nend\n\n\
                  - | **n** | 日本語 ⚠\u{fe0f} | `c` |\n  |:--|:-:|--:|\n  | a \\| b | 👨\u{200d}👩\u{200d}👧 | [l](u) |\n\
                  prose\n\n> ```md\n> x | y\n> ---|---\n> 1 | 2\n> ```";
    for end in (0..=answer.len()).filter(|end| answer.is_char_boundary(*end)) {
        let mut cache = HighlightCache::default();
        for width in 0..=80 {
            for line in &render(&answer[..end], &default_theme(), width, &mut cache) {
                line.rows(width);
            }
        }
    }
}

#[test]
fn inline_drops_emphasis_code_and_comments() {
    let cases = [
        (
            "**Planning the response.** <!-- --> Next",
            "Planning the response.  Next",
        ),
        ("*a* _b_ __c__ ***d*** ~~e~~ ~f~", "a b c d e f"),
        ("`x` ``a ` b`` `` ` ``", "x a ` b `"),
        ("**bold `code`** end", "bold code end"),
        ("**two\nlines**", "two\nlines"),
        ("a <!-- one\ntwo --> b", "a  b"),
        ("<!-- --> **after**", " after"),
        ("**a**\n\n<!-- -->", "a"),
        ("<!-- -->\n\n  b", "  b"),
        ("done <!-- -->", "done"),
        ("> <!-- x -->\n> more", "> more"),
        ("- <!-- x -->\n- b", "- b"),
        ("> - <!--\n>   x\n>   -->\n> - b", "> - b"),
    ];
    for (source, expected) in cases {
        assert_eq!(inline(source), expected, "{source:?}");
    }
}

#[test]
fn inline_drops_link_syntax_and_keeps_the_address() {
    let cases = [
        (
            "[**the** docs](https://a.b \"t\")",
            "the docs (https://a.b)",
        ),
        ("<https://a.b>", "https://a.b"),
        ("[](https://a.b)", "https://a.b"),
        ("![a *chart*](c.png)", "a chart"),
        (
            "[x][r]\n\n[r]: https://a.b",
            "x (https://a.b)\n\n[r]: https://a.b",
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(inline(source), expected, "{source:?}");
    }
}

#[test]
fn inline_keeps_block_markers_indents_and_literal_characters() {
    for source in [
        "# Title\n- item\n  - nested\n1. x\n> quoted\n\n---",
        "```\n**kept** <!-- in code -->\n```",
        "    indented **code**",
        "  lead\n      and continuation",
        "snake_case_name and 2 * 3 * 4 and Vec<String>",
        "a ** b and `open",
    ] {
        assert_eq!(inline(source), source);
    }
    assert_eq!(
        inline("- **one**\n> `two`\n## *three*"),
        "- one\n> two\n## three"
    );
}

#[test]
fn inline_leaves_no_terminal_escape() {
    for source in ["a\u{1b}[31mred", "**a&#27;[31m** [b](&#27;c) `&#x1b;`"] {
        assert!(!inline(source).contains('\u{1b}'), "{source:?}");
    }
}

/// What copying all of `source` puts in the plain text.
fn copied(source: &str) -> String {
    let lines = render(source, &default_theme(), 80, &mut HighlightCache::default());
    let sources: Vec<_> = lines.iter().map(LogicalLine::source).collect();
    let selected: Vec<_> = lines
        .iter()
        .zip(&sources)
        .enumerate()
        .map(|(at, (line, source))| SelectedLine {
            newlines: usize::from(at > 0),
            source,
            range: 0..source.len(),
            copy: line.copy.as_deref(),
        })
        .collect();
    plain_text(&selected)
}

const TABLE: &str = "| A | B |\n|---|---|\n| 1 | 2 |";

/// `TABLE` in a markdown fence, each line behind `prefix` and the first behind `first`.
fn fenced(first: &str, prefix: &str) -> String {
    let lines = ["```md"].into_iter().chain(TABLE.lines()).chain(["```"]);
    let lines: Vec<_> = lines.collect();
    format!("{first}{}", lines.join(&format!("\n{prefix}")))
}

#[test]
fn a_fence_inside_lists_and_quotes_is_unwrapped_in_them() {
    assert_eq!(
        drawn(&fenced("- ", "  ")),
        ["⏺ •  A      B", "    ━━━━━  ━━━━━", "     1      2"]
    );
    assert_eq!(
        drawn(&fenced("- a\n  - ", "    ")),
        [
            "⏺ • a",
            "      •  A      B",
            "        ━━━━━  ━━━━━",
            "         1      2"
        ]
    );
    assert_eq!(
        drawn(&fenced("> - ", ">   ")),
        ["⏺ > •  A      B", "  >   ━━━━━  ━━━━━", "  >    1      2"]
    );
}

#[test]
fn an_unwrapped_table_stands_apart_as_a_bare_one_does() {
    let bare = format!("intro\n\n{TABLE}\n\nafter");
    for source in [
        format!("intro\n{}\nafter", fenced("", "")),
        format!("intro\n\n{}\n\nafter", fenced("", "")),
    ] {
        assert_eq!(drawn(&source), drawn(&bare), "{source:?}");
    }
    assert_eq!(
        drawn(&format!("- a\n  {}\n- b", fenced("", "  ")))[..2],
        ["⏺ • a", "     A      B"]
    );
    assert_eq!(
        drawn(&format!("```md\nSome *prose*.\n\n{TABLE}\n```")),
        [
            "⏺ Some prose.",
            "",
            "   A      B",
            "  ━━━━━  ━━━━━",
            "   1      2"
        ]
    );
}

#[test]
fn only_a_closed_fence_is_unwrapped() {
    let code = ["⏺ | A | B |", "  |---|---|"];
    for source in [
        "```md\n| A | B |\n|---|---|",
        "~~~md\n| A | B |\n|---|---|\n```",
        "````md\n| A | B |\n|---|---|\n```",
    ] {
        assert_eq!(drawn(source)[..2], code, "{source:?}");
    }
    // The end of its quote leaves a fence open.
    assert_eq!(
        drawn("> ```md\n> | A | B |\n> |---|---|\n\nb")[..2],
        ["⏺ > | A | B |", "  > |---|---|"]
    );
    // As do blank lines and another item.
    assert_eq!(
        drawn("- ```md\n  | A | B |\n  |---|---|\n\n- b")[..2],
        ["⏺ • | A | B |", "    |---|---|"]
    );
    assert_eq!(drawn("```md\n```\n\nb"), ["⏺ b"]);
}

#[test]
fn a_fence_inside_an_unwrapped_one_stays_code() {
    let rows = drawn(&format!("````md\n{TABLE}\n\n{}\n````", fenced("", "")));
    assert_eq!(rows[4..], ["  | A | B |", "  |---|---|", "  | 1 | 2 |"]);
}

#[test]
fn a_backtick_in_the_info_makes_no_fence_and_loses_no_line() {
    let rows = drawn("```md `x`\nkept\n```");
    assert!(rows.join("\n").contains("md x"), "{rows:?}");
    assert!(rows.iter().any(|row| row.ends_with("kept")), "{rows:?}");
}

#[test]
fn an_unwrapped_table_copies_as_a_table() {
    assert_eq!(copied(&fenced("", "")), TABLE);
    assert_eq!(
        copied(&fenced("> ", "> ")),
        format!("> {}", TABLE.replace('\n', "\n> "))
    );
}
