//! Codex's plain-text cases of `transcript_view/table_copy_tests.rs` at commit 52baeae2e1
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: they run on Miso's lines, and cover the
//! layouts Miso draws.

use crate::markdown::copy::{SelectedLine, plain_text};
use crate::markdown::{HighlightCache, render};
use crate::projection::LogicalLine;
use crate::theme::colors;
use miso_core::config::ThemeName;
use std::ops::Range;

/// A grid at 80 columns, a shrunk one at 40, records beside their labels at 30 and under them at
/// 12.
const WIDTHS: [u16; 4] = [80, 40, 30, 12];

const TABLE: &str = "| Task | Status | Next step |\n|---|---|---|\n| Task 1 | Complete | Review results |\n| Task 2 | In progress | Finish implementation |";

fn lines(markdown: &str, width: u16) -> Vec<LogicalLine> {
    let theme = colors(ThemeName::Default);
    render(markdown, theme, width, &mut HighlightCache::default())
}

/// The drawn words of all the lines, a newline between each two.
fn drawn(lines: &[LogicalLine]) -> String {
    let sources: Vec<_> = lines.iter().map(LogicalLine::source).collect();
    sources.join("\n")
}

/// What a selection of a range of [`drawn`] copies, as the transcript trims it.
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
    plain_text(&selected).trim_matches('\n').to_string()
}

/// What is copied from the first `from` to the end of the first `to` after it.
#[track_caller]
fn between_at(markdown: &str, width: u16, from: &str, to: &str) -> String {
    let lines = lines(markdown, width);
    let text = drawn(&lines);
    let start = text.find(from).expect("from");
    let end = start + text[start..].find(to).expect("to") + to.len();
    copy(&lines, start..end)
}

#[track_caller]
fn all_at(markdown: &str, width: u16) -> String {
    let lines = lines(markdown, width);
    copy(&lines, 0..drawn(&lines).len())
}

/// [`all_at`] at every width.
#[track_caller]
fn all(markdown: &str) -> String {
    let copies = WIDTHS.map(|width| all_at(markdown, width));
    assert!(copies.iter().all(|copy| *copy == copies[0]), "{copies:#?}");
    copies.into_iter().next().unwrap()
}

#[test]
fn a_whole_table_is_a_pipe_table_at_every_width() {
    let layouts = WIDTHS.map(|width| drawn(&lines(TABLE, width)));
    assert!(layouts.windows(2).all(|pair| pair[0] != pair[1]));

    assert_eq!(all(TABLE), TABLE);
}

#[test]
fn one_cell_and_part_of_one_copy_as_their_text() {
    for width in WIDTHS {
        assert_eq!(
            between_at(TABLE, width, "Complete", "Complete"),
            "Complete",
            "{width}"
        );
        assert_eq!(between_at(TABLE, width, "mple", "mple"), "mple", "{width}");
    }
}

#[test]
fn a_wrapped_cell_joins_with_the_space_its_wrap_dropped() {
    let cell = "Finish the implementation of averyveryveryverylongidentifier today";
    let source = format!("| Task | Next step |\n|---|---|\n| one | {cell} |");

    for width in WIDTHS {
        assert!(!drawn(&lines(&source, width)).contains(cell) || width == 80);
        assert_eq!(
            between_at(&source, width, "Finish", "today"),
            cell,
            "{width}"
        );
    }
    assert_eq!(all(&source), source);
}

#[test]
fn part_of_a_row_leaves_the_other_cells_empty() {
    assert_eq!(
        between_at(TABLE, 80, "plete", "Review"),
        "|  |  |  |\n|---|---|---|\n|  | plete | Review |"
    );
}

#[test]
fn body_cells_alone_leave_the_header_cells_empty() {
    assert_eq!(
        between_at(TABLE, 80, "Task 1", "implementation"),
        "|  |  |  |\n|---|---|---|\n| Task 1 | Complete | Review results |\n| Task 2 | In progress | Finish implementation |"
    );
}

#[test]
fn a_record_label_is_its_header_cell() {
    for width in [30, 12] {
        assert_eq!(between_at(TABLE, width, "Status", "Status"), "Status");
        assert_eq!(
            between_at(TABLE, width, "Status", "Complete"),
            "|  | Status |  |\n|---|---|---|\n|  | Complete |  |",
            "{width}"
        );
        // Labels that every record repeats are copied once, and only as far as selected.
        assert_eq!(
            between_at(TABLE, width, "Next step", "Status"),
            "| Task | Status | Next step |\n|---|---|---|\n|  |  | Review results |\n| Task 2 |  |  |",
            "{width}"
        );
    }
}

#[test]
fn a_repeated_label_never_adds_what_was_not_selected() {
    let source = "| alpha SECRET omega |\n|---|\n| long_value_one |\n| long_value_two |";

    let copied = between_at(source, 12, "omega", "alpha");

    assert!(!copied.contains("SECRET"), "{copied}");
}

#[test]
fn pipes_are_escaped_in_a_table_and_backslashes_stay() {
    let source = "| a \\| b | C |\n|:---|---:|\n| `x\\|y` | c:\\\\dir \\*star\\* |";
    let copied = "| a \\| b | C |\n|:---|---:|\n| x\\|y | c:\\dir *star* |";

    assert_eq!(all(source), copied);
    for width in WIDTHS {
        assert_eq!(between_at(source, width, "x|", "|y"), "x|y", "{width}");
    }
}

#[test]
fn a_header_alone_copies_the_same_when_it_is_drawn_as_typed() {
    let source = "| a \\| b | Second |\n|:---:|---|";
    assert!(drawn(&lines(source, 8)).contains(":---:|"));

    for width in [80, 12, 8, 4] {
        assert_eq!(all_at(source, width), source, "{width}");
        assert_eq!(between_at(source, width, "Sec", "ond"), "Second");
    }
}

#[test]
fn empty_cells_keep_their_places() {
    let source = "| A | B |\n|---|---|\n|  | right |\n|  |  |\n| left |  |";

    assert_eq!(all(source), source);
}

#[test]
fn prose_quotes_and_lists_go_round_a_table() {
    for source in [
        "Before\n\n| A | B |\n|---|---|\n| one | two |\n\nAfter",
        "> Before\n>\n> | A | B |\n> |---|---|\n> | one | two |\n>\n> After",
        "1. Before\n\n   | A | B |\n   |---|---|\n   | one | two |\n\n   After",
        "- | A | B |\n  |---|---|\n  | one | two |\n- next",
        "| A | B |\n|---|---|\n| one | two |\n\n| C | D |\n|---|---|\n| three | four |",
    ] {
        assert_eq!(all(source), source);
    }
}

#[test]
fn a_line_the_parser_took_into_a_table_stands_apart() {
    let source = "| A | B |\n|---|---|\n| one | two |\nAfter.";

    assert_eq!(all(source), "| A | B |\n|---|---|\n| one | two |\n\nAfter.");
}

#[test]
fn a_selection_from_prose_into_one_cell_ends_with_its_text() {
    assert_eq!(
        between_at("Before\n\n| A | B |\n|---|---|", 80, "Before", "A"),
        "Before\n\nA"
    );
    assert_eq!(
        between_at(
            "> | A | B |\n> |---|---|\n> | one | two |",
            80,
            "two",
            "two"
        ),
        "two"
    );
}

#[test]
fn rules_and_padding_alone_copy_nothing() {
    for width in WIDTHS {
        let lines = lines(TABLE, width);
        let mut start = 0;
        for line in drawn(&lines).split('\n') {
            let end = start + line.len();
            if line.contains(['━', '─']) {
                assert_eq!(copy(&lines, start..end), "", "{width}");
            }
            start = end + 1;
        }
    }
    let lines = lines(TABLE, 80);
    let gap = drawn(&lines).find("Status").unwrap();
    assert_eq!(copy(&lines, gap - 2..gap), "");
}

#[test]
fn a_word_with_no_width_after_a_dropped_space_draws_and_copies() {
    for (source, width) in [
        ("| h |\n|---|\n| abc \u{200b} ééé |", 7),
        ("| abc &#8203; def |\n|---|", 7),
        ("| h |\n|---|\n| 中文中 \u{2060} 中文 |", 10),
    ] {
        all_at(source, width);
    }
}

/// Cells that wrap awkwardly: characters with no width, marks, wide characters and joined emoji.
const AWKWARD: [&str; 8] = [
    "abc \u{200b} ééé",
    "中文中 \u{2060} 中文",
    "e\u{301}e\u{301}e\u{301} a\u{301} \u{301} x",
    "\u{26a0}\u{fe0f} 1\u{fe0f}\u{20e3} ⚠**\u{fe0f}**",
    "👨\u{200d}👩\u{200d}👧 👨**\u{200d}👩** family",
    "ab \u{200b}\u{200b} \u{2060} cd &#32; `x \u{200b} y`",
    "\u{200b}",
    "averyveryverylongword \u{200b}and more words after it",
];

#[test]
fn awkward_cells_copy_the_same_at_every_width() {
    for (index, cell) in AWKWARD.iter().enumerate() {
        let next = AWKWARD[(index + 1) % AWKWARD.len()];
        for source in [
            format!("| h |\n|---|\n| {cell} |\n| {next} |"),
            format!("| {cell} | b |\n|---|---|\n| {next} | {cell} |\n| abcdefghijklmno | {next} |"),
        ] {
            let wide = all_at(&source, 0);
            for width in 1..=40 {
                let lines = lines(&source, width);
                for line in &lines {
                    line.rows(width);
                }
                let copied = copy(&lines, 0..drawn(&lines).len());
                assert_eq!(copied, wide, "{width}: {source:?}");
            }
        }
    }
}
