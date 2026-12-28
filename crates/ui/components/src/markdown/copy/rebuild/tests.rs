//! Codex's inline, link and escaping cases of `transcript_view/markdown_copy_tests.rs` and
//! `markdown_element_copy_tests.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: they run on Miso's lines and expected values follow what Miso draws.

use crate::markdown::copy::{markdown, plain_text, with_selected};
use crate::markdown::{HighlightCache, render, render_html};
use crate::projection::LogicalLine;
use crate::theme::colors;
use miso_core::config::ThemeName;
use std::ops::Range;

fn lines(source: &str, width: u16) -> Vec<LogicalLine> {
    let theme = colors(ThemeName::Default);
    render(source, theme, width, &mut HighlightCache::default())
}

/// The drawn words of all the lines, a newline between each two.
fn drawn(lines: &[LogicalLine]) -> String {
    let sources: Vec<_> = lines.iter().map(LogicalLine::source).collect();
    sources.join("\n")
}

/// The plain text and the Markdown of a selection of a range of [`drawn`].
fn copy(lines: &[LogicalLine], range: Range<usize>) -> (String, Option<String>) {
    let trimmed = |text: String| text.trim_matches('\n').to_string();
    with_selected(lines, range, |selected| {
        (
            trimmed(plain_text(selected)),
            markdown(selected).map(trimmed),
        )
    })
}

/// The Markdown from the first `from` to the end of the last `to`, the same at every width.
#[track_caller]
fn between(source: &str, from: &str, to: &str) -> Option<String> {
    let copies = [80, 24, 12].map(|width| {
        let lines = lines(source, width);
        let text = drawn(&lines);
        let start = text.find(from).expect("from");
        let end = text.rfind(to).expect("to") + to.len();
        copy(&lines, start..end).1
    });
    assert!(copies.iter().all(|copy| *copy == copies[0]), "{copies:?}");
    copies.into_iter().next().unwrap()
}

fn all(source: &str) -> Option<String> {
    let lines = lines(source, 80);
    copy(&lines, 0..drawn(&lines).len()).1
}

#[track_caller]
fn html(source: &str) -> String {
    render_html(&all(source).expect("markdown"))
}

#[test]
fn escaping_protects_punctuation_and_block_prefixes() {
    for (source, expected) in [
        (r"&#32;&#32;\- item", r"&#32;&#32;\- item"),
        ("&#32;&#32;123.)", r"&#32;&#32;123\.)"),
        ("12\u{2003}.", "12\u{2003}\\."),
        ("12 3.", "12 3."),
        ("\u{2003}12 )", "\u{2003}12 \\)"),
        ("12.34)", r"12\.34)"),
        ("word - text", "word - text"),
        ("\u{2003}+", "\u{2003}\\+"),
        (":-", r"\:-"),
        ("a*b_c`d<e&f|g#h", r"a\*b\_c\`d\<e\&f\|g\#h"),
    ] {
        assert_eq!(all(source).as_deref(), Some(expected), "{source:?}");
    }
}

#[test]
fn partial_markup_is_balanced_and_preserves_selected_characters() {
    for (source, selected, expected) in [
        ("**hello café界**", "café界", "**café界**"),
        ("before * first *", "first", "first"),
        ("before **hello world** after", " world", "&#32;**world**"),
        (
            "**strong *nested* text**",
            "strong nested text",
            "**strong _nested_ text**",
        ),
        (
            r"escaped \![label](https://example.com)",
            "escaped !label",
            r"escaped \![label](<https://example.com>)",
        ),
        (
            "[documentation](https://example.com)",
            "ment",
            "[ment](<https://example.com>)",
        ),
        (
            "escaped \\*literal\\* &amp; `code`",
            "*literal* & code",
            "\\*literal\\* \\& `code`",
        ),
        (
            "~~gone~~ and ``a`b``",
            "gone and a`b",
            "~~gone~~ and ``a`b``",
        ),
    ] {
        assert_eq!(
            between(source, selected, selected).as_deref(),
            Some(expected),
            "{source}"
        );
    }
}

#[test]
fn inline_boundaries_keep_their_formatting() {
    for (source, expected) in [
        (
            "_a **b**_**c**",
            "<p><em>a</em> <strong><em>b</em>c</strong></p>\n",
        ),
        (
            "a*b*c a**b**c",
            "<p>a<em>b</em>c a<strong>b</strong>c</p>\n",
        ),
        ("&#97;_b_&#99;", "<p>a<em>b</em>c</p>\n"),
        ("&#97;__b__&#99;", "<p>a<strong>b</strong>c</p>\n"),
        ("&#97;*!*&#98;", "<p>a<em>!</em>b</p>\n"),
        (
            "&#97;**_b_**&#99;",
            "<p>a<strong><em>b</em></strong>c</p>\n",
        ),
        (
            "&#97;**`b`**&#99;",
            "<p>a<strong><code>b</code></strong>c</p>\n",
        ),
        (
            "*[a **b**](https://example.com) c*",
            "<p><a href=\"https://example.com\"><em>a</em> <strong><em>b</em></strong></a> <em>c</em></p>\n",
        ),
        (
            "&#32;&#32;&#32;&#32;**hello**",
            "<p>    <strong>hello</strong></p>\n",
        ),
        ("&amp;amp;", "<p>&amp;amp;</p>\n"),
        (r"1\) literal", "<p>1) literal</p>\n"),
        ("foo\n\\=\\=\\=", "<p>foo\n===</p>\n"),
        ("first  \nsecond", "<p>first<br />\nsecond</p>\n"),
    ] {
        assert_eq!(html(source), expected, "{source:?} {:?}", all(source));
    }
}

#[test]
fn a_web_link_keeps_its_address_and_the_drawn_one_is_not_repeated() {
    let source = "read [the *guide*](https://example.com/?x=&amp;amp;) now";
    assert_eq!(
        all(source).as_deref(),
        Some("read [the _guide_](<https://example.com/?x=&amp;amp;>) now")
    );
    assert_eq!(
        all("<https://example.com>").as_deref(),
        Some("[https://example.com](<https://example.com>)")
    );
    assert_eq!(
        all("[](https://example.com)").as_deref(),
        Some("[https://example.com](<https://example.com>)")
    );
    // Only the drawn address is selected: it copies as the words it is.
    assert_eq!(
        between("[docs](https://example.com)", "https", ".com").as_deref(),
        Some("https://example.com")
    );
    assert_eq!(
        between("[docs](https://example.com)", "docs", "example").as_deref(),
        Some("[docs](<https://example.com>)")
    );
}

#[test]
fn another_link_stays_words() {
    for destination in ["javascript:alert(1)", "file:///etc/passwd", "/repo/file.rs"] {
        let source = format!("[go]({destination})");
        let copied = all(&source).expect("markdown");
        assert!(!copied.contains("]("), "{copied}");
        assert!(!render_html(&copied).contains("<a "), "{copied}");
    }
}

#[test]
fn blocks_keep_their_structure() {
    for (source, expected) in [
        ("## Title", "<h2>Title</h2>\n"),
        (
            "> quoted **words**",
            "<blockquote>\n<p>quoted <strong>words</strong></p>\n</blockquote>\n",
        ),
        ("first\n\n---", "<p>first</p>\n<hr />\n"),
        (
            "3. one\n4. two\n   - nested",
            "<ol start=\"3\">\n<li>one</li>\n<li>two\n<ul>\n<li>nested</li>\n</ul>\n</li>\n</ol>\n",
        ),
        (
            "| A | B |\n|---|---|\n| **x** | `a\\|b` [w](https://e.com) |",
            "<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody>\n<tr><td><strong>x</strong></td><td><code>a|b</code> <a href=\"https://e.com\">w</a></td></tr>\n</tbody></table>\n",
        ),
        (
            "Prose\n\n> ```\n> quoted\n> ```\n\n```rust\nlet a = 1;\n\nlet b;\n```",
            "<p>Prose</p>\n<blockquote>\n<pre><code>quoted\n</code></pre>\n</blockquote>\n<pre><code class=\"language-rust\">let a = 1;\n\nlet b;\n</code></pre>\n",
        ),
        (
            "- ```\n  one\n  ```\n- ```\n  two\n  ```\n\nafter",
            "<ul>\n<li>\n<pre><code>one\n</code></pre>\n</li>\n<li>\n<pre><code>two\n</code></pre>\n</li>\n</ul>\n<p>after</p>\n",
        ),
        (
            "Prose\n\n````text\n  *literal* <tag>\n```\n````",
            "<p>Prose</p>\n<pre><code class=\"language-text\">  *literal* &lt;tag&gt;\n```\n</code></pre>\n",
        ),
    ] {
        assert_eq!(html(source), expected, "{source:?} {:?}", all(source));
    }
}

#[test]
fn a_marker_alone_on_its_line_keeps_what_is_under_it() {
    for (source, expected) in [
        ("- - a", "-\n  - a"),
        ("- x\n\n\n  -", "- x\n\n  -"),
        ("- ```\n\n  a\n  ```\n\nb", "- ```\n  \n  a\n  ```\n\nb"),
        ("- ```\n\nb", "-\n\nb"),
    ] {
        assert_eq!(all(source).as_deref(), Some(expected), "{source:?}");
    }
}

#[test]
fn a_record_keeps_the_formatting_of_its_cells() {
    let source =
        "| Name | What it does |\n|---|---|\n| **bold** | _a_ rather longer value that wraps |";
    let lines = lines(source, 20);

    let copied = copy(&lines, 0..drawn(&lines).len()).1.expect("markdown");

    assert!(
        copied.contains("| **bold** | _a_ rather longer"),
        "{copied}"
    );
}

#[test]
fn a_line_the_parser_took_into_a_table_keeps_its_formatting() {
    let source = "| A | B |\n|---|---|\n| one | two |\n**After**.";

    assert!(html(source).ends_with("<p><strong>After</strong>.</p>\n"));
}

#[test]
fn code_inline_code_and_one_cell_alone_have_no_markdown() {
    assert_eq!(all("```\nlet a = *b*;\n```"), None);
    assert_eq!(all("- ```\n  one\n  ```"), None);
    assert_eq!(between("before `something` after", "some", "some"), None);
    assert_eq!(between("| A |\n|---|\n| **cell** |", "cell", "cell"), None);
}

#[test]
fn a_cell_copied_with_text_outside_its_table_is_not_escaped_for_one() {
    let source = "| A |\n|---|\n| `ls \\| wc` |\n\nAfter";

    assert_eq!(
        between(source, "ls", "After").as_deref(),
        Some("`ls | wc`\n\nAfter")
    );
}

#[test]
fn an_unused_link_definition_copies_as_typed() {
    let source = "**Log**\n\n[INFO]: started";
    let lines = lines(source, 80);

    let copied = copy(&lines, 0..drawn(&lines).len()).0;

    assert_eq!(copied, "Log\n\n[INFO]: started");
    assert!(html(source).contains("[INFO]: started"), "{}", html(source));
}

#[test]
fn only_selected_content_is_rebuilt() {
    let source = "secret **shown** hidden\n\n| A | SECRET |\n|---|---|\n| one | two |";
    let lines = lines(source, 80);
    let text = drawn(&lines);
    let start = text.find("shown").unwrap();

    assert_eq!(
        copy(&lines, start..start + 5).1.as_deref(),
        Some("**shown**")
    );
    let start = text.find("one").unwrap();
    assert_eq!(
        copy(&lines, start..text.len()).1.as_deref(),
        Some("|  |  |\n|---|---|\n| one | two |")
    );
}

/// What the lines draw, as words.
fn words(source: &str) -> Vec<String> {
    let text = drawn(&lines(source, 80));
    text.split_whitespace().map(str::to_string).collect()
}

/// The rebuilt Markdown draws the words the source drew, so nothing literal turned into markup.
#[track_caller]
fn round_trips(source: &str) {
    if let Some(copied) = all(source) {
        assert_eq!(words(&copied), words(source), "{source:?} => {copied:?}");
    }
}

#[test]
fn literal_text_stays_literal() {
    for text in [
        "*a* _b_ \\ `c` <d> &amp; e|f # g - h + i = j ~~k~~ ![l](m) [n]: o",
        "# h",
        "- item",
        "+ item",
        "1. one",
        "1) one",
        "> quote",
        "| a |\n|---|",
        "a\n---",
        "a\n===",
        "a\n:-",
        "```",
        "~~~",
        "    indented",
        "<!-- c -->",
        "<script>alert(1)</script>",
    ] {
        // Each as typed, and with every mark escaped or in code.
        let escaped: String = text
            .chars()
            .flat_map(|ch| {
                ch.is_ascii_punctuation()
                    .then_some('\\')
                    .into_iter()
                    .chain([ch])
            })
            .collect();
        for source in [
            text.to_string(),
            escaped.clone(),
            format!("> {escaped}"),
            format!("- {escaped}"),
            format!("**{escaped}**"),
            format!("x ```` {text} ````"),
            format!("x\n\n~~~~\n{text}\n~~~~"),
            format!("| h |\n|---|\n| {} |\n| 2 |", escaped.replace('\n', " ")),
        ] {
            round_trips(&source);
        }
    }
}

#[test]
fn random_punctuation_round_trips() {
    const PIECES: [&str; 32] = [
        "a",
        "1",
        " ",
        " ",
        ".",
        ")",
        "-",
        "+",
        "=",
        "#",
        ">",
        "*",
        "**",
        "_",
        "`",
        "```",
        "~",
        "\\",
        "<",
        "&",
        "|",
        "!",
        "[",
        "]",
        "(",
        ":",
        "\n",
        "\n",
        "\n\n",
        "https://e.com",
        ";",
        "\"",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..20_000 {
        let length = 1 + next() % 14;
        let source: String = (0..length).map(|_| PIECES[next() % PIECES.len()]).collect();
        round_trips(&source);
    }
}

#[test]
fn only_a_language_name_is_copied_from_a_fence() {
    let hidden = "para\n\n```&#10;hidden-line-one&#10;&#27;two\nshown\n```";
    assert_eq!(all(hidden).as_deref(), Some("para\n\n```\nshown\n```"));
    for (info, language) in [
        ("rust,ignore", "rust"),
        ("c++ title", "c++"),
        ("objective-c", "objective-c"),
        ("c#", "c#"),
        ("sh&#10;hidden", ""),
        ("a(hidden)", ""),
        ("\u{200b}hidden", ""),
    ] {
        let source = format!("para\n\n```{info}\nshown\n```");
        let expected = format!("para\n\n```{language}\nshown\n```");
        assert_eq!(all(&source), Some(expected), "{info:?}");
    }
}

#[test]
fn inline_code_alone_in_a_line_taken_into_a_table_has_no_markdown() {
    let source = "| A | B |\n|---|---|\n| one | two |\nSee `code` here.";
    assert_eq!(between(source, "code", "code"), None);
}
