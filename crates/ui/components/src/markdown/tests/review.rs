//! The review mode: nothing the user approves goes unseen.

use crate::markdown::HighlightCache;
use crate::markdown::copy::{markdown, with_selected};
use crate::markdown::review::{review_lines, review_rows};
use crate::text::approval_text;
use crate::theme::default_theme;
use ratatui::widgets::Paragraph;

/// The rows of `source`, without their padding.
fn rows(source: &str, width: u16) -> Vec<String> {
    review_rows(source, &default_theme(), width)
        .iter()
        .map(|row| row.to_string().trim_end().to_string())
        .collect()
}

#[test]
fn ordinary_blocks_are_rendered() {
    let source = "# Plan\n\nDo **this** and `that`, see [docs](https://a.dev) <https://b.dev>.\n\n\
                  1. one\n2. two\n   - three\n\n> said\n\n---\n\n```rust\nfn a() {}\n```\n\n\
                  | a | b |\n|:--|--:|\n| 1 \\| 2 | `c` |\n\nhard\\\nbreak \\*\n\nSetext\n===\n\n\
                  ## Closed ##";
    assert_eq!(
        rows(source, 80),
        [
            "  # Plan",
            "",
            "  Do this and that, see docs (https://a.dev) https://b.dev.",
            "",
            "  1. one",
            "  2. two",
            "      • three",
            "",
            "  > said",
            "",
            "  ———",
            "",
            "  rust",
            "  fn a() {}",
            "",
            "   a          b",
            "  ━━━━━━━  ━━━━━",
            "   1 | 2      c",
            "",
            "  hard",
            "  break *",
            "",
            "  # Setext",
            "",
            "  ## Closed",
        ]
    );
    assert_eq!(
        rows("alpha beta gamma", 12),
        ["  alpha", "  beta", "  gamma"]
    );
    assert_eq!(rows("", 80), Vec::<String>::new());
}

#[test]
fn a_block_that_would_drop_something_is_drawn_as_typed() {
    // Each row of the output is a line of the source behind the gutter.
    for source in [
        "a <!-- hidden --> b",
        "<!-- hidden -->",
        "<div>\n<!-- hidden -->\n</div>",
        "- item\n\n  <!-- hidden -->",
        "```rust ignore-all\nx\n```",
        "```run-this-now\nx\n```",
        "  ```sh {hidden}\nx\n```",
        "```ru&#115;t\nx\n```",
        "![alt](https://hidden.dev)",
        "![alt](a.png \"hidden\")",
        "[a](https://a.dev \"hidden\")",
        "[a](<https://a.dev> 'hidden')",
        "[a](&#104;idden)",
        "[a][hidden]\n\n[hidden]: https://a.dev",
        "[hidden]: https://a.dev",
        "[hidden]: <> \"say\"",
        "[//]: # (hidden)",
        "a[^1]\n\n[^1]: hidden",
        "| a |\n|---|\n| 1 | hidden |",
        "| a |\n|---|\n| 1 | --- |",
        "a &#27;[8mhidden",
        "a &#x202E; b &zwnj; &shy; &#0; &NewLine; &Tab;",
        "> `a\n> b`",
        "1. one\n999. two",
        "007. bond",
        "[]()",
    ] {
        let expected: Vec<String> = source
            .lines()
            .map(|line| {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("  {line}")
                }
            })
            .collect();
        assert_eq!(rows(source, 80), expected, "{source:?}");
    }
}

#[test]
fn only_the_block_that_hides_something_is_drawn_as_typed() {
    assert_eq!(
        rows(
            "**a**\n\nb <!-- c -->\n\n**d**\n\n[e]: f\n[e]: g\n\n**h**",
            80
        ),
        [
            "  a",
            "",
            "  b <!-- c -->",
            "",
            "  d",
            "",
            "  [e]: f",
            "  [e]: g",
            "",
            "  h"
        ]
    );
}

#[test]
fn a_markdown_fence_stays_code() {
    assert_eq!(
        rows("```md\n| a |\n|---|\n<!-- hidden -->\n```", 80),
        ["  md", "  | a |", "  |---|", "  <!-- hidden -->"]
    );
}

#[test]
fn a_fence_in_a_list_item_stays_rendered_with_its_language_in_the_item() {
    assert_eq!(
        rows("1. one\n\n   ```sh\n   ls\n   ```\n2. two", 80),
        ["  1. one", "", "     sh", "     ls", "", "  2. two"]
    );
}

#[test]
fn a_fence_is_labelled_with_the_word_it_is_tagged_with() {
    for (source, drawn) in [
        ("```text\nx\n```", vec!["  text", "  x"]),
        ("```\nx\n```", vec!["  x"]),
        ("    x", vec!["      x"]),
        ("```sh\n```", vec!["  sh"]),
    ] {
        assert_eq!(rows(source, 80), drawn, "{source:?}");
    }
}

/// The Markdown a selection of all of `source`, as reviewed, copies as.
fn copied(source: &str) -> Option<String> {
    let theme = default_theme();
    let lines = review_lines(source, &theme, 80, &mut HighlightCache::default());
    with_selected(&lines, 0..usize::MAX, markdown)
}

#[test]
fn copying_a_labelled_block_gives_one_fence_with_its_language() {
    assert_eq!(
        copied("Run:\n\n```sh\nls\n```").as_deref(),
        Some("Run:\n\n```sh\nls\n```")
    );
    let list = copied("- a\n- ```sh\n  ls\n  ```").expect("copied");
    assert_eq!(list, "- a\n\n- ```sh\n  ls\n  ```");
}

#[test]
fn characters_that_draw_nothing_are_escapes() {
    let hidden = [
        0x00, 0x07, 0x0d, 0x1b, 0x7f, 0x85, 0x9b, 0xad, 0x34f, 0x61c, 0x115f, 0x180e, 0x200b,
        0x200c, 0x200d, 0x200e, 0x200f, 0x2028, 0x2029, 0x202a, 0x202e, 0x2060, 0x2066, 0x2069,
        0x3164, 0xfe00, 0xfe0f, 0xfeff, 0xffa0, 0xfff9, 0xe0000, 0xe0041, 0xe007f, 0xe0100,
    ];
    for code in hidden {
        let c = char::from_u32(code).expect("a character");
        let escape = format!("\\u{{{code:X}}}");
        for source in [
            format!("a{c}b"),
            format!("`a{c}b`"),
            format!("```\na{c}b\n```"),
            format!("[a{c}b](c)"),
            format!("| a{c}b |\n|---|"),
            format!("<i x=\"a{c}b\">"),
        ] {
            let drawn = rows(&source, 80).join("\n");
            assert!(drawn.contains(&escape), "{source:?}: {drawn:?}");
            assert!(!drawn.contains(c), "{source:?}: {drawn:?}");
        }
    }
    // An escape sequence keeps what follows it.
    assert_eq!(rows("\u{1b}]0;hidden", 80), ["  \\u{1B}]0;hidden"]);
}

#[test]
fn tabs_draw_as_spaces_to_the_next_stop() {
    assert_eq!(
        rows("```\nfunc a() {\n\tb()\t// c\n}\n```", 80),
        ["  func a() {", "      b() // c", "  }"]
    );
    assert_eq!(
        rows("- a\n\t- b\n\n\tc", 80),
        rows("- a\n    - b\n\n    c", 80)
    );
}

#[test]
fn a_crlf_is_a_line_end_and_a_lone_cr_an_escape() {
    let source = "# Plan\n\n- one\n- two\n\n```rust\nfn a() {}\n```\n\nhard\\\nbreak";
    assert_eq!(rows(&source.replace('\n', "\r\n"), 80), rows(source, 80));
    assert_eq!(
        rows("```\na\r\r\nb\rc\n```", 80),
        [r"  a\u{D}", r"  b\u{D}c"]
    );
}

#[test]
fn the_selector_of_an_emoji_or_keycap_is_left_out() {
    for (source, drawn) in [
        ("\u{26a0}\u{fe0f} x", "\u{26a0} x"),
        ("\u{2b50}\u{fe0f}", "\u{2b50}"),
        ("1\u{fe0f}\u{20e3}", "1\u{20e3}"),
        ("1\u{fe0f}", r"1\u{FE0F}"),
        ("\u{65e5}\u{fe0f}", "\u{65e5}\\u{FE0F}"),
        ("\u{26a0}\u{fe0e}", "\u{26a0}\\u{FE0E}"),
        ("\u{26a0}\u{fe0f}\u{fe0f}", "\u{26a0}\\u{FE0F}"),
        (
            "\u{26a0}\u{fe0f}\u{e0148}\u{e0165}",
            "\u{26a0}\\u{E0148}\\u{E0165}",
        ),
        ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\\u{200D}\u{1f4bb}"),
    ] {
        assert_eq!(rows(source, 80), [format!("  {drawn}")], "{source:?}");
    }
    let many = format!("{}hidden", "\u{26a0}\u{fe0f}".repeat(100));
    for width in [10, 40, 80] {
        let drawn = rows(&many, width).concat().replace(' ', "");
        assert!(drawn.ends_with("hidden"), "{width}: {drawn:?}");
    }
}

#[test]
fn a_typed_escape_keeps_its_single_backslash() {
    assert_eq!(
        rows("```\n\\u{200B} \"\\n\"\n```", 80),
        [r#"  \u{200B} "\n""#]
    );
}

#[test]
fn what_does_not_fit_is_never_clipped() {
    let deep = format!("{}hidden", "> ".repeat(100));
    let table = format!(
        "{}| a | b |\n{0}|---|---|\n{0}| c | hidden |",
        "> ".repeat(8)
    );
    let marker = "- - - - - - - - - - - hidden";
    for source in [deep.as_str(), table.as_str(), marker] {
        for width in [10, 20, 40, 80] {
            let drawn = review_rows(source, &default_theme(), width);
            assert!(
                drawn.iter().all(|row| row.width() <= usize::from(width)),
                "{source:?} at {width}: {drawn:?}"
            );
            let text: String = rows(source, width)
                .iter()
                .map(|row| row.replace(' ', ""))
                .collect();
            assert!(text.contains("hidden"), "{source:?} at {width}: {text:?}");
        }
    }
}

/// Every letter, digit and symbol that is not punctuation is drawn, in order. Markdown syntax is
/// punctuation, save a fence's language, which these name none of.
#[test]
fn no_document_loses_a_character_of_its_text() {
    let documents = [
        "# T 日本語 {#id}\n\nx <!-- y --> z\n\n<!-- open",
        "Para\n[not]: a definition\n\n[used]\n\n[used]: u \"title\"\n\n[used]: again",
        "---\ntitle: front\n---\n\n+++\nmore: matter\n+++\n\n- [x] task $math$ H~2~O ^up^ [[wiki]]",
        "> [!NOTE]\n> alert\n\nterm\n: meaning",
        "a  \nb\\\nc\n\n<span onclick=\"d\">e</span> <![CDATA[f]]> <?g?> <!H i>",
        "![j](k 'l') [![m](n)](o) [p](q(r)s) <t@u.dev> <v:w> &amp; &copy; &#65; &bogus;",
        "- a\n\n      code b\n\n  c\n\n> ```\n> d\n> ```\n\n    e\n\n~~~\nf\n~~~\n\n``` \ng",
        "| h | i |\n|---|---|\n| j |\n| k | l | m | n |\nspill\n\n|o|\n|-|",
        "*p **q** r* ~~s~~ `` t ` u `` <b\nv> w\n\n10) x\n11) y\n\n3. z\n3. z",
        "\u{200b}a\u{e0041}b\r\nc\td\u{0}e",
        "- h\n\n  ```rust\n  fn i() {}\n  ```",
    ];
    let visible = |text: &str| -> Vec<char> {
        text.chars()
            .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
            .filter(|c| !c.is_control() && !matches!(c, '\u{200b}' | '\u{e0041}' | '—'))
            .collect()
    };
    for document in documents {
        for width in [0, 24, 200] {
            let drawn = visible(&rows(document, width).concat());
            let mut drawn = drawn.iter();
            for c in visible(document) {
                assert!(
                    drawn.any(|d| *d == c),
                    "{c:?} of {document:?} at {width}: {:#?}",
                    rows(document, width)
                );
            }
        }
    }
}

/// What the terminal gets of `row`, without spaces.
fn on_screen(row: &ratatui::text::Line<'_>, width: u16) -> String {
    let area = ratatui::layout::Rect::new(0, 0, width, 1);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    ratatui::widgets::Widget::render(Paragraph::new(row.clone()), area, &mut buffer);
    let drawn: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
    drawn.replace(' ', "")
}

/// The wrap counts columns and ratatui draws them: where they differ, a row's end is cut off.
#[test]
fn no_wide_or_combining_character_cuts_off_a_row() {
    let units = [
        "\u{ff76}\u{ff9e}",
        "\u{ff8a}\u{ff9f}",
        "\u{ff9e}",
        "a\u{ff9f}",
        "\u{304b}\u{3099}",
        "e\u{301}",
        "\u{65e5}",
        "\u{ff21}",
        "\u{1f44d}\u{1f3fd}",
        "\u{261d}\u{1f3fd}",
        "\u{1f3fd}",
        "\u{1f1ef}\u{1f1f5}",
        "\u{1f469}\u{200d}\u{1f4bb}",
        "\u{26a0}\u{fe0f}",
        "1\u{fe0f}\u{20e3}",
        "a\u{20dd}",
        "\u{1100}\u{1161}\u{11a8}",
        "\u{ac00}\u{11a8}",
        "\u{e01}\u{e33}",
        "\u{e81}\u{eb3}",
        "\u{915}\u{94d}\u{937}\u{93f}",
        "\u{915}\u{93e}",
        "\u{995}\u{9be}",
        "\u{644}\u{627}",
        "\u{628}\u{650}",
        "\u{600}1",
        "\u{1780}\u{17d2}\u{1780}",
        "\u{1a15}\u{1a17}\u{200d}\u{1a10}",
        "\u{2d31}\u{2d7f}\u{2d31}",
        "\u{a4f8}\u{a4fc}",
        "\u{fffd}",
    ];
    let mut cut = std::collections::BTreeMap::new();
    for unit in units {
        let text = unit.repeat(60);
        for source in [
            format!("{text}END"),
            format!("- {text} END"),
            format!("```\n{text}END\n```"),
            format!("| {text}END |\n|---|"),
            format!("| a | {}END |\n|---|---|", unit.repeat(8)),
        ] {
            for width in [9, 10, 20, 21, 40, 41, 79, 80] {
                let rows = review_rows(&source, &default_theme(), width);
                for row in &rows {
                    let text = row.to_string().replace(' ', "");
                    let drawn = on_screen(row, width);
                    if drawn != text {
                        cut.entry(unit).or_insert((width, text, drawn));
                    }
                }
            }
        }
    }
    assert!(cut.is_empty(), "{cut:#?}");
}

#[test]
fn only_the_lines_that_end_a_table_are_prose() {
    for source in [
        "| a | b |\n|---|---|\n| 1 | 2 |\nmid\n| 3 | 4 |",
        "a | b\n---|---\n1 | 2\nmid\n3 | 4",
    ] {
        assert_eq!(
            rows(source, 80),
            [
                "   a      b",
                "  \u{2501}\u{2501}\u{2501}\u{2501}\u{2501}  \u{2501}\u{2501}\u{2501}\u{2501}\u{2501}",
                "   1      2",
                "  \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}  \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
                "   mid",
                "  \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}  \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}",
                "   3      4",
            ],
            "{source:?}"
        );
    }
    let trailing = rows("| a | b |\n|---|---|\n| 1 | 2 |\nafter\nmore", 80);
    assert_eq!(trailing[2..], ["   1      2", "  after", "  more"]);
}

#[test]
fn marks_that_may_be_part_of_the_text_are_drawn_as_typed() {
    for typed in [
        "copy src/*.rs and lib/*.rs",
        "edit __init__.py",
        "__init__",
        "*tmp and old*",
        "mount ~/data:~/backup",
        r#"set "~/a", "~/b""#,
        "2*3*4",
        "a**2 + b**2",
        "2**3**4",
        "SELECT count(*), max(*)",
        r#"origin: "*", headers: "*""#,
        "**/*.rs and **/*.toml",
        "skip **/dist/** too",
        "src/**/*.rs and lib/**/*.rs",
        "dist/**, build/**",
        "foo.**, bar.**",
        r#""**", "**""#,
        "delete *.log and build/*",
        "(*a*) _b_ ~~c~~ __d__",
        "**crates/ui/**",
        "globs: **/*.ts,**/*.tsx",
        r#""**/dist","**/build""#,
        "**/a,**/b,**/c",
    ] {
        assert_eq!(rows(typed, 80), [format!("  {typed}")], "{typed:?}");
    }
    // Only the bold of a pair inside single marks is ordinary.
    assert_eq!(rows("***e***", 80), ["  *e*"]);
}

#[test]
fn ordinary_bold_is_drawn_without_its_marks() {
    for (typed, drawn) in [
        ("**Done**. **b**,", "Done. b,"),
        ("**Miso**'s **read**-only", "Miso's read-only"),
        ("**Yes**/no **A**/**B**", "Yes/no A/B"),
        (
            "**Goal**\u{2014}cut, \u{662f}**\u{91cd}\u{70b9}**\u{5185}",
            "Goal\u{2014}cut, \u{662f}\u{91cd}\u{70b9}\u{5185}",
        ),
        ("**/plan** and **.env**", "/plan and .env"),
        ("[**docs**](https://a.dev)", "docs (https://a.dev)"),
    ] {
        assert_eq!(rows(typed, 80), [format!("  {drawn}")], "{typed:?}");
    }
}

#[test]
fn emphasis_that_keeps_its_marks_leaves_its_block_rendered() {
    assert_eq!(
        rows("- one *word*\n- ~~Drop the table~~\n- **three**", 80),
        [
            "  \u{2022} one *word*",
            "  \u{2022} ~~Drop the table~~",
            "  \u{2022} three",
        ]
    );
    let table = rows("| a | b |\n|---|---|\n| *y* | 1 |\n| long | 2 |", 80);
    assert_eq!(table[0], "   a       b");
    assert_eq!(table[2], "   *y*     1");
    assert_eq!(table[4], "   long    2");
}

#[test]
fn kept_marks_take_the_style_and_a_single_tilde_none() {
    let theme = default_theme();
    for (source, style) in [
        ("*a*", theme.markdown.emphasis),
        ("__a__", theme.markdown.strong),
        ("~~a~~", theme.markdown.strikethrough),
        ("~a~", ratatui::style::Style::default()),
    ] {
        let drawn = review_rows(source, &theme, 80);
        let text = drawn[0]
            .spans
            .iter()
            .filter(|span| !span.content.trim().is_empty());
        assert_eq!(drawn[0].to_string().trim(), source);
        for span in text {
            assert_eq!(
                span.style.add_modifier,
                theme.item_card_body.patch(style).add_modifier,
                "{source:?}: {span:?}"
            );
        }
    }
}

#[test]
fn copying_emphasis_that_keeps_its_marks_does_not_double_them() {
    assert_eq!(copied("*a*").as_deref(), Some(r"\*a\*"));
    assert_eq!(copied("~~a~~").as_deref(), Some(r"\~\~a\~\~"));
    assert_eq!(copied("**a**").as_deref(), Some("**a**"));
}

#[test]
fn a_character_that_would_take_no_cell_is_never_left_out() {
    for (source, drawn) in [
        ("\u{301}a", vec!["  \\u{301}a"]),
        // One cell takes both styles, so the accent stays on its letter.
        ("**a**\u{301}", vec!["  a\u{301}"]),
        // A cell's padding is apart from its text, so nothing there takes the accent.
        ("| \u{301}a |\n|---|", vec!["  | \u{301}a |", "  |---|"]),
    ] {
        assert_eq!(rows(source, 80), drawn, "{source:?}");
    }
}

/// As [`no_document_loses_a_character_of_its_text`], in the cells the terminal gets.
#[test]
fn every_character_of_a_documents_text_reaches_the_screen_in_order() {
    let documents = [
        "| a | b |\n|---|---|\n| c | d |\nmid\n| e | f |\nend",
        "g | h\n---|---\ni | j\nk\nl | m",
        "\u{301}n\n\n**o**\u{301}p `q`\u{302} [r](s)\u{303}\n\n- \u{304}t",
        "| u**v**\u{301} |\n|---|\n| \u{302}w |",
        "```rust\nlet x = \"\u{301}\"; // \u{302}\n```",
        "*y* __z__ ~A~ ~~B~~ src/**/C \u{1100}\u{1161}\u{11a8} \u{e01}\u{e34} \u{304b}\u{3099}",
    ];
    // Without whitespace and punctuation, which Markdown's syntax is made of.
    let visible = |text: &str| -> Vec<char> {
        text.chars()
            .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
            .collect()
    };
    for document in documents {
        for width in [80, 200] {
            let screen: String = review_rows(document, &default_theme(), width)
                .iter()
                .map(|row| on_screen(row, width))
                .collect();
            let drawn = visible(&screen);
            let mut drawn = drawn.iter();
            // A mark that no character takes is expected as its escape.
            for c in visible(&approval_text(document)) {
                assert!(
                    drawn.any(|d| *d == c),
                    "{c:?} of {document:?} at {width}: {screen:?}"
                );
            }
        }
    }
}

#[test]
fn a_table_with_sound_marks_draws_as_records_that_fit() {
    let marks = "\u{ff76}\u{ff9e}".repeat(8);
    let source = format!("| a | b |\n|---|---|\n| {marks} | {marks} |");
    let rows = rows(&source, 30);
    assert!(!rows.iter().any(|row| row.contains('|')), "{rows:?}");
    // Not the source, which is what a row too wide for the view falls back to.
    assert_eq!(rows.concat().matches('\u{ff9e}').count(), 16, "{rows:?}");
}
