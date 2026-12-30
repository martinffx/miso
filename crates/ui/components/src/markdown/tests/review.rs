//! The review mode: nothing the user approves goes unseen.

use crate::markdown::review::review_rows;
use crate::theme::default_theme;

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
        ["  | a |", "  |---|", "  <!-- hidden -->"]
    );
}

#[test]
fn characters_that_draw_nothing_are_escapes() {
    let hidden = [
        0x00, 0x07, 0x09, 0x0d, 0x1b, 0x7f, 0x85, 0x9b, 0xad, 0x34f, 0x61c, 0x115f, 0x180e, 0x200b,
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
