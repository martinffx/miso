//! Codex's plain-text cases of `codex-rs/tui/src/transcript_view/markdown_copy_tests.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: they select byte ranges of the
//! drawn words rather than drag over cells.

use super::{SelectedLine, plain_text};
use crate::markdown::{HighlightCache, render};
use crate::projection::LogicalLine;
use crate::theme::colors;
use miso_core::config::ThemeName;
use std::ops::Range;

fn lines(markdown: &str, width: u16) -> Vec<LogicalLine> {
    let theme = colors(ThemeName::Default);
    render(markdown, theme, width, &mut HighlightCache::default())
}

/// The drawn words of all the lines, a newline between each two.
fn drawn(lines: &[LogicalLine]) -> String {
    let sources: Vec<_> = lines.iter().map(LogicalLine::source).collect();
    sources.join("\n")
}

/// What a selection of a range of [`drawn`] copies.
fn copy(lines: &[LogicalLine], range: Range<usize>) -> String {
    let sources: Vec<_> = lines.iter().map(LogicalLine::source).collect();
    let mut selected = Vec::new();
    let mut start = 0;
    for (line, source) in lines.iter().zip(&sources) {
        let end = start + source.len();
        if end >= range.start && start <= range.end {
            selected.push(SelectedLine {
                newlines: usize::from(!selected.is_empty()),
                source,
                range: range.start.saturating_sub(start)..range.end.min(end) - start,
                copy: line.copy.as_deref(),
            });
        }
        start = end + 1;
    }
    plain_text(&selected)
}

/// What is copied from the first `from` to the end of the last `to`, at every width.
#[track_caller]
fn between(markdown: &str, from: &str, to: &str) -> String {
    let copies = [80, 24, 12].map(|width| {
        let lines = lines(markdown, width);
        let text = drawn(&lines);
        let start = text.find(from).expect("from");
        let end = text.rfind(to).expect("to") + to.len();
        copy(&lines, start..end)
    });
    assert!(copies.iter().all(|copy| *copy == copies[0]), "{copies:?}");
    copies.into_iter().next().unwrap()
}

#[track_caller]
fn all(markdown: &str) -> String {
    let lines = lines(markdown, 80);
    copy(&lines, 0..drawn(&lines).len())
}

#[test]
fn a_list_copies_its_markers_without_the_markup() {
    let source = "- setting `closeRequested_`,\n- removing the tailer from `tailers_`,\n- clearing /repo/my_notes!.txt.";

    assert_eq!(
        all(source),
        "- setting closeRequested_,\n- removing the tailer from tailers_,\n- clearing /repo/my_notes!.txt."
    );
}

#[test]
fn lists_keep_nesting_and_paragraphs_without_sibling_spacers() {
    let source = "3. first item long enough to wrap\n4. second item\n   - nested `code`\n\n     another paragraph\n   - next nested\n5. final item\n\nOutside.\n\n- # Reading\n  `gauge` value";

    assert_eq!(
        all(source),
        "3. first item long enough to wrap\n4. second item\n   - nested code\n\n     another paragraph\n   - next nested\n5. final item\n\nOutside.\n\n- # Reading\n  gauge value"
    );
}

#[test]
fn a_selected_part_of_a_container_keeps_its_structure() {
    for (source, from, to, expected) in [
        (
            "- parent\n  - nested `code`",
            "nested",
            "code",
            "- nested code",
        ),
        (
            "1. first\n2. **second**",
            "irst",
            "second",
            "1. irst\n2. second",
        ),
        (
            "10. first\n\n    second paragraph\n11. next",
            "first",
            "next",
            "10. first\n\n    second paragraph\n11. next",
        ),
        (
            "1. intro\n\n   more words\n2. next",
            "words",
            "next",
            "1. words\n2. next",
        ),
        (
            "- outer A\n  - inner A\n- outer B\n  - inner B",
            "inner A",
            "inner B",
            "- inner A\n- outer B\n  - inner B",
        ),
        (
            "10. before\n\n    ```\n    code\n    ```\n\n    after",
            "before",
            "after",
            "10. before\n\n    code\n\n    after",
        ),
        (
            "- outer\n  - before\n\n    ```\n    code\n    ```\n\n    after",
            "before",
            "after",
            "- before\n\n  code\n\n  after",
        ),
        (
            "Before\n\n    indented_code()\n\nAfter",
            "Before",
            "After",
            "Before\n\nindented_code()\n\nAfter",
        ),
        (
            "10. intro\n\n    ```\n    code\n    ```\n\n    after",
            "code",
            "after",
            "10. code\n\n    after",
        ),
        // Unlike Codex, a selection inside a quote keeps its markers.
        (
            "> - outer\n>   > - nested `code`",
            "nested",
            "code",
            "> > - nested code",
        ),
        (
            "> - intro\n>\n>   ```\n>   code\n>   ```\n>\n>   after",
            "code",
            "after",
            "> - code\n>\n>   after",
        ),
    ] {
        assert_eq!(between(source, from, to), expected, "{source:?}");
    }
}

#[test]
fn a_part_of_inline_code_copies_only_what_is_selected() {
    for (source, selected) in [
        ("before `something` after", "something"),
        ("before `something` after", "some"),
        ("- # Reading\n  `gauge` value", "aug"),
        ("before `something` after", "thing"),
        ("before `closeRequested_` after", "Requested"),
        ("before ``a`b`` after", "a`"),
        ("- **`café界_*`**", "café界_*"),
        ("before `  leading and trailing  ` after", " leading"),
        (r"before ``real\_literal\!`` after", r"real\_literal\!"),
    ] {
        assert_eq!(between(source, selected, selected), selected, "{source:?}");
    }
}

#[test]
fn a_partial_line_takes_its_markers_only_from_its_start() {
    for (source, from, to, expected) in [
        ("prefix    suffix", "    suffix", "suffix", "    suffix"),
        ("**prefix    suffix**", "    suffix", "suffix", "    suffix"),
        ("> prefix    suffix", "    suffix", "suffix", "    suffix"),
        ("> prefix suffix", "prefix", "prefix", "> prefix"),
        ("- prefix suffix", "suffix", "suffix", "suffix"),
        ("- prefix suffix", "prefix", "prefix", "- prefix"),
        ("- prefix suffix", "• ", "prefix", "- prefix"),
        ("- ## Title", "##", "Title", "- ## Title"),
    ] {
        assert_eq!(between(source, from, to), expected, "{source:?}");
    }
}

#[test]
fn an_empty_item_copies_its_marker_and_a_rule_as_drawn() {
    assert_eq!(all("- one\n-\n- two"), "- one\n-\n- two");
    assert_eq!(all("Before\n\n> ---\n\nAfter"), "Before\n\n> ———\n\nAfter");
}

#[test]
fn code_alone_is_literal_and_loses_its_containers() {
    let source =
        "Prose\n\n> - ````text\n>     *literal* <tag> \\n value ** 2\n>   ```\n>   ````\n\nAfter";
    let selected = "  *literal* <tag> \\n value ** 2\n```";

    assert_eq!(between(source, selected, "```"), selected);
    // From the marker of an item that code opens.
    assert_eq!(
        between("- ```\n  one\n  two\n  ```", "• ", "two"),
        "one\ntwo"
    );
}
