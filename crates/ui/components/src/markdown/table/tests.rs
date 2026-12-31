//! The table tests of OpenAI Codex, `codex-rs/tui/src/markdown_render.rs`,
//! `markdown_render_tests.rs` and `markdown.rs` at commit 52baeae2e1 (Apache-2.0, see
//! `LICENSE-CODEX`). Modified for Miso: they draw logical lines behind the answer gutter, two cells
//! wider than Codex's rooms, and cells wrap at spaces only.

use super::super::table_width::{Cell, column_widths, metrics};
use crate::markdown::{HighlightCache, render};
use crate::projection::LogicalLine;
use crate::theme::default_theme;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::Span;
use ratatui::widgets::{Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation;

fn lines(source: &str, width: u16) -> Vec<LogicalLine> {
    render(
        source,
        &default_theme(),
        width,
        &mut HighlightCache::default(),
    )
}

/// The drawn rows of `source` at `width`, without their padding.
fn drawn(source: &str, width: u16) -> Vec<String> {
    lines(source, width)
        .iter()
        .flat_map(|line| line.rows(width))
        .map(|row| row.to_string().trim_end().to_string())
        .collect()
}

/// The cells `text` takes as it is drawn.
fn cells(text: &str) -> usize {
    text.graphemes(true)
        .map(|g| usize::from(g.cell_width()))
        .sum()
}

/// The cell where `text` starts on `row`.
fn column_of(row: &str, text: &str) -> usize {
    cells(
        &row[..row
            .find(text)
            .unwrap_or_else(|| panic!("{text:?} in {row:?}"))],
    )
}

fn assert_fits(source: &str, widths: std::ops::RangeInclusive<u16>) {
    for width in widths {
        for row in drawn(source, width) {
            assert!(cells(&row) <= usize::from(width), "{width}: {row:?}");
        }
    }
}

fn is_grid(rows: &[String]) -> bool {
    rows.iter().any(|row| row.contains('━'))
}

#[test]
fn a_grid_has_a_header_a_rule_and_rows() {
    let source = "| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n";
    assert_eq!(
        drawn(source, 80),
        [
            "⏺  A      B",
            "  ━━━━━  ━━━━━",
            "   1      2",
            "  ─────  ─────",
            "   3      4"
        ]
    );
    let lines = lines(source, 80);
    let style = |line: usize, text: &str| {
        let rows = lines[line].rows(80);
        let span = rows[0]
            .spans
            .iter()
            .find(|span| span.content.contains(text));
        span.expect("the span").style
    };
    assert!(style(0, "A").add_modifier.contains(Modifier::BOLD));
    assert!(!style(2, "1").add_modifier.contains(Modifier::BOLD));
    assert_eq!(style(1, "━"), default_theme().subtle);
}

#[test]
fn alignment_follows_the_markers() {
    let source = "| Left | Center | Right |\n|:-----|:------:|------:|\n| a | b | c |\n";
    let rows = drawn(source, 80);
    assert_eq!(rows[0], "⏺  Left    Center    Right");
    assert_eq!(rows[2], "   a         b           c");
}

#[test]
fn rules_separate_rows_after_wrapped_content() {
    let source = "| Key | Description |\n| --- | --- |\n\
                  | -v | Enable very verbose logging output for debugging |\n| -q | Quiet output |\n";
    let rows = drawn(source, 32);
    let end = rows.iter().position(|row| row.contains("debugging"));
    let rules: Vec<usize> = (0..rows.len())
        .filter(|at| rows[*at].contains(['━', '─']))
        .collect();
    assert!(
        rows.iter().any(|row| row.contains("Enable very verbose")),
        "{rows:?}"
    );
    assert_eq!(rules.len(), 2, "{rows:?}");
    assert!(Some(rules[1]) > end, "{rows:?}");
    assert_fits(source, 6..=80);
}

#[test]
fn one_fragmented_compact_record_keeps_the_grid() {
    let source = "| Key | Date | State |\n| --- | --- | --- |\n| short | 2025-01-01 | Ready |\n\
                  | verylongidentifier | 2025-02-02 | Ready |\n| final | 2025-03-03 | Done |\n";
    assert_eq!(
        drawn(source, 42),
        [
            "⏺  Key                Date          State",
            "  ━━━━━━━━━━━━━━━━━  ━━━━━━━━━━━━  ━━━━━━━",
            "   short              2025-01-01    Ready",
            "  ─────────────────  ────────────  ───────",
            "   verylongidentif    2025-02-02    Ready",
            "   ier",
            "  ─────────────────  ────────────  ───────",
            "   final              2025-03-03    Done",
        ]
    );
}

#[test]
fn systemic_compact_fragmentation_draws_records() {
    let source = "| Key | Notes |\n| --- | --- |\n\
                  | firstlongid | A readable explanatory sentence for this row. |\n\
                  | secondlongid | Another readable explanatory sentence for this row. |\n\
                  | short | A final readable explanatory sentence for this row. |\n";
    let rule = "  ─────────────────";
    let record = |key: &str, notes: &[&str]| {
        let mut rows = vec![
            "   Key".to_string(),
            format!("    {key}"),
            "   Notes".to_string(),
        ];
        rows.extend(notes.iter().map(|note| format!("    {note}")));
        rows
    };
    let mut expected = record(
        "firstlongid",
        &["A readable", "explanatory", "sentence for", "this row."],
    );
    expected.push(rule.to_string());
    expected.extend(record(
        "secondlongid",
        &[
            "Another",
            "readable",
            "explanatory",
            "sentence for",
            "this row.",
        ],
    ));
    expected.push(rule.to_string());
    expected.extend(record(
        "short",
        &[
            "A final",
            "readable",
            "explanatory",
            "sentence for",
            "this row.",
        ],
    ));
    expected[0] = "⏺  Key".to_string();
    assert_eq!(drawn(source, 19), expected);
}

#[test]
fn starved_prose_columns_draw_aligned_records() {
    let source = "| Issue | Activity | Complexity | Why start |\n| --- | ---: | ---: | --- |\n\
        | [#24485: newline shortcut fails in PyCharm terminal on Windows](https://github.com/openai/codex/issues/24485) | `+1` 0, substantive comments 0 | Low | New, deterministic regression range; localized composer/keymap path. |\n\
        | [#23926: Vim composer `e` stalls at word end](https://github.com/openai/codex/issues/23926) | `+1` 0, comments 0 | Low | Standing best quick win; deterministic motion bug. |\n";
    let rows = drawn(source, 78);
    assert!(!is_grid(&rows), "{rows:?}");
    assert!(
        rows[0].starts_with("⏺  Issue       #24485: newline"),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row == "   Activity    +1 0, substantive comments 0")
    );
    assert!(rows.iter().any(|row| row == "   Complexity  Low"));
    let rule = format!("  {}", "─".repeat(76));
    assert!(rows.contains(&rule), "{rows:?}");
    assert_fits(source, 6..=80);
}

#[test]
fn a_narrow_path_column_draws_stacked_records() {
    let source = "| Session | Why useful | Detected table blocks |\n| --- | --- | --- |\n\
        | [2026-05-25 current gallery](/Users/felipe.coury/.codex/sessions/2026/05/25/rollout-2026-05-25T18-13-09-019e60fc-0518-7c21-9596-980fe97225ba.jsonl) | The large gallery from this thread: emojis, links, emphasis, code, alignment, paragraphs, and a 30+ row table | 7 |\n";
    let rows = drawn(source, 44);
    assert_eq!(rows[0], "⏺  Session");
    assert_eq!(rows[1], "    2026-05-25 current gallery");
    assert!(rows.iter().any(|row| row == "   Why useful"), "{rows:?}");
    assert!(
        rows.iter().any(|row| row == "   Detected table blocks"),
        "{rows:?}"
    );
    assert_eq!(rows.last().map(String::as_str), Some("    7"));
    assert_fits(source, 6..=80);
}

#[test]
fn file_paths_wrap_before_the_prose_column_collapses() {
    let source = "| Unit | Files | Adds | Removes | What It Adds |\n|---|---:|---:|---:|---|\n\
        | Suggestion engine and unit coverage | [next_prompt_suggestion.rs](/Users/example/code/codex/codex-rs/core/src/next_prompt_suggestion.rs:1), [next_prompt_suggestion_tests.rs](/Users/example/code/codex/codex-rs/core/src/next_prompt_suggestion_tests.rs:1) | 704 | 0 | Sampling workflow, stable-history checks, tool-flow suppression, fast reasoning profile, filtering rules, cancellation and timeout. |\n\
        | Model instruction fragment and contextual isolation | [next_prompt_suggestion.rs](/Users/example/code/codex/codex-rs/core/src/context/next_prompt_suggestion.rs:1) | 54 | 0 | Synthetic suggestion prompt and an isolation test for ordinary user text. |\n";
    let rows = drawn(source, 122);
    assert!(is_grid(&rows), "{rows:?}");
    assert!(
        rows[2].contains("Suggestion engine and unit coverage"),
        "{rows:?}"
    );
    assert!(rows[2].contains("Sampling workflow"), "{rows:?}");
    assert_fits(source, 6..=130);
}

#[test]
fn halfwidth_sound_marks_stay_aligned() {
    let source = "| Key | Notes |\n| --- | --- |\n| ｶﾞﾊﾟtail | First ｶﾞ row with an escaped \\| pipe. |\n\
                  | short | Final ｶﾞﾊﾟ row. |\n";
    let rows = drawn(source, 40);
    let notes = column_of(&rows[0], "Notes");
    for text in ["First", "Final"] {
        let row = rows.iter().find(|row| row.contains(text)).expect(text);
        assert_eq!(column_of(row, text), notes, "{rows:?}");
    }
    assert_fits(source, 6..=40);
}

/// Each drawn row of `source`, as the symbols of the terminal cells it lands in.
fn screen(source: &str, width: u16) -> Vec<Vec<String>> {
    let area = Rect::new(0, 0, width, 1);
    lines(source, width)
        .iter()
        .flat_map(|line| line.rows(width))
        .map(|row| {
            let mut buffer = Buffer::empty(area);
            Paragraph::new(row).render(area, &mut buffer);
            let symbols = buffer.content().iter();
            symbols.map(|cell| cell.symbol().to_string()).collect()
        })
        .collect()
}

#[test]
fn sound_marks_leave_later_columns_in_place_and_a_full_row_whole() {
    let marks = "\u{ff76}\u{ff9e}\u{ff8a}\u{ff9f}";
    let source = format!(
        "| a | b | c |\n|---|---|---|\n| x | {marks} | {}Z |\n| y | plain | short Q |\n",
        marks.repeat(8)
    );
    for width in [30, 40] {
        let rows = screen(&source, width);
        let column = |symbol: &str| {
            rows.iter()
                .find_map(|row| row.iter().position(|cell| cell == symbol))
                .unwrap_or_else(|| panic!("{symbol} at {width}: {rows:?}"))
        };
        let last = column("c");
        assert_eq!(column("s"), last, "{rows:?}");
        // The full row ends the last column: nothing of it is cut off.
        let drawn: String = rows.iter().flat_map(|row| &row[last..]).cloned().collect();
        let kept: String = drawn.chars().filter(|c| !c.is_whitespace()).collect();
        let cell = format!("c{}ZshortQ", marks.repeat(8));
        let kept: String = kept
            .chars()
            .filter(|c| !matches!(c, '\u{2501}' | '\u{2500}'))
            .collect();
        assert_eq!(kept, cell, "{width}: {rows:?}");
    }
}

#[test]
fn columns_align_with_wide_characters_and_emoji() {
    // CJK, a sign that U+FE0F widens, and a joined family.
    let source = "| a | b |\n|---|---|\n| 日本語 | x1 |\n| \u{26a0}\u{fe0f} | x2 |\n\
                  | 👨\u{200d}👩\u{200d}👧 | x3 |\n| plain | x4 |\n";
    let rows = drawn(source, 80);
    let second = column_of(&rows[0], "b");
    for text in ["x1", "x2", "x3", "x4"] {
        let row = rows.iter().find(|row| row.contains(text)).expect(text);
        assert_eq!(column_of(row, text), second, "{rows:?}");
    }
    assert_fits(source, 6..=80);
}

#[test]
fn a_grid_turns_into_records_as_the_width_falls() {
    let source = "| Name | State | Owner |\n|---|---|---|\n| alpha | running | 日本語 |\n\
                  | beta | stopped | nobody |\n";
    assert!(is_grid(&drawn(source, 40)));
    let narrow = drawn(source, 24);
    assert!(!is_grid(&narrow), "{narrow:?}");
    assert_eq!(narrow[0], "⏺  Name   alpha");
    // Once records, never a grid again.
    let grids: Vec<bool> = (6..=80)
        .map(|width| is_grid(&drawn(source, width)))
        .collect();
    assert!(
        grids.windows(2).all(|pair| !pair[0] || pair[1]),
        "{grids:?}"
    );
    assert_fits(source, 6..=80);
}

#[test]
fn a_table_that_cannot_fit_as_a_grid_draws_records() {
    let source =
        "| c1 | c2 | c3 | c4 | c5 | c6 |\n|---|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 | 6 |\n";
    let rows = drawn(source, 22);
    assert_eq!(rows[0], "⏺  c1  1");
    assert_eq!(rows[5], "   c6  6");
    assert_eq!(rows.len(), 6);
}

#[test]
fn a_header_alone_draws_as_a_grid_or_as_pipes() {
    let source = "| Alpha | Be\\|ta |\n|:---|---:|\n";
    assert_eq!(
        drawn(source, 80),
        ["⏺  Alpha    Be|ta", "  ━━━━━━━  ━━━━━━━"]
    );
    assert_eq!(
        drawn(source, 8),
        [
            "⏺ |", "  Alpha", "  |", "  Be\\|t", "  a |", "  |:---", "  |---:", "  |"
        ]
    );
}

#[test]
fn a_header_is_a_paragraph_until_its_delimiter_row_arrives() {
    assert_eq!(drawn("| a | b |\n", 80), ["⏺ | a | b |"]);
    assert_eq!(drawn("| a | b |\n|--", 80), ["⏺ | a | b |", "  |--"]);
    assert_eq!(drawn("| a | b |\n|---|---|\n| 1", 80)[2], "   1");
}

#[test]
fn a_paragraph_the_table_took_in_follows_it_as_prose() {
    let source = "| A | B |\n|---|---|\n| one | two |\nTrailing prose that is long.\n";
    assert_eq!(
        drawn(source, 20),
        [
            "⏺  A      B",
            "  ━━━━━  ━━━━━",
            "   one    two",
            "  Trailing prose",
            "  that is long.",
        ]
    );
    let html = "| A | B |\n|---|---|\n| one | two |\nHTML block:\n<div>After.</div>\n";
    assert_eq!(
        drawn(html, 40)[3..],
        ["  HTML block:", "", "  <div>After.</div>"]
    );
    // A sparse row written with pipes, or the only column of one, stays a row.
    assert!(drawn("| A | B |\n|---|---|\n| kept: |  |\n", 40)[2].contains("kept:"));
    assert_eq!(
        drawn("| A | B |\n|---|---|\n| Vec<T> | |\n", 40)[2..],
        ["   Vec<T>"]
    );
    assert_eq!(drawn("| A |\n|---|\nkept\n", 40)[2], "   kept");
}

#[test]
fn cells_keep_their_inline_styles_and_stay_one_safe_line() {
    let source = "| a | b |\n|---|---|\n| `code` <!-- x --> | one&#10;two&#27;[31m Vec<String> |\n";
    assert_eq!(drawn(source, 80)[2], "   code     one two Vec<String>");
    let row = &lines(source, 80)[2];
    let spans = row.rows(80).remove(0).spans;
    let code = spans.iter().find(|span| span.content == "code");
    let theme = default_theme();
    assert_eq!(
        code.map(|span: &Span<'_>| span.style),
        Some(theme.item_card_body.patch(theme.markdown.code))
    );
    assert!(!row.source().chars().any(char::is_control));
}

#[test]
fn a_line_of_a_table_draws_its_source_after_the_prefix() {
    let source = "> - | a | 日本 |\n>   |---|---|\n>   | wraps over several rows here | |\n";
    for width in [0, 12, 24, 80] {
        let lines = lines(source, width);
        for line in &lines {
            let rows = line.rows(width);
            assert_eq!(rows.len(), 1, "{width}");
            assert!(
                rows[0]
                    .to_string()
                    .trim_end()
                    .ends_with(line.source().trim_end())
            );
        }
    }
}

#[test]
fn a_table_sits_in_a_list_and_in_a_quote() {
    assert_eq!(
        drawn(
            "intro\n\n- | A | B |\n  |---|---|\n  | 1 | 2 |\n\nafter",
            40
        ),
        [
            "⏺ intro",
            "",
            "  •  A      B",
            "    ━━━━━  ━━━━━",
            "     1      2",
            "",
            "  after",
        ]
    );
    assert_eq!(
        drawn("> | A | B |\n> |---|---|\n> | 1 | 2 |\n", 40),
        ["⏺ >  A      B", "  > ━━━━━  ━━━━━", "  >  1      2"]
    );
    // The prefixes come out of the room.
    let long = "> - | Name | Value |\n>   |---|---|\n>   | alpha | a longer 日本語 value |\n";
    assert_fits(long, 10..=60);
}

#[test]
fn a_markdown_fence_that_holds_a_table_is_a_table() {
    let grid = ["⏺  A      B", "  ━━━━━  ━━━━━", "   1      2"];
    for info in ["markdown", "md", "MD title"] {
        let source = format!("```{info}\n| A | B |\n|---|---|\n| 1 | 2 |\n```\n");
        assert_eq!(drawn(&source, 80), grid, "{info}");
    }
    assert_eq!(drawn("~~~~md\nA | B\n---|---\n1 | 2\n~~~~\n", 80), grid);
    assert_eq!(
        drawn("> ```md\n> | A | B |\n> |---|---|\n> ```\n", 80),
        ["⏺ >  A      B", "  > ━━━━━  ━━━━━"]
    );
}

#[test]
fn other_fences_stay_code() {
    let table = "| A | B |\n|---|---|";
    let code = ["⏺ | A | B |", "  |---|---|"];
    for source in [
        format!("```rust\n{table}\n```"),
        format!("```\n{table}\n```"),
        // While it streams, and for as long as it stays open.
        format!("```md\n{table}\n"),
    ] {
        assert_eq!(drawn(&source, 80), code, "{source:?}");
    }
    assert_eq!(
        drawn(&format!("````sh\n```md\n{table}\n```\n````"), 80),
        ["⏺ ```md", "  | A | B |", "  |---|---|", "  ```"]
    );
    // No delimiter right under a header.
    assert_eq!(
        drawn("```md\n| A | B |\n\n|---|---|\n```", 80),
        ["⏺ | A | B |", "", "  |---|---|"]
    );
    // A table's fence does not shift the code after it.
    assert_eq!(
        drawn(&format!("```md\n{table}\n```\n\n```\nx\n```\n"), 80)[2..],
        ["", "  x"]
    );
}

/// A header and the cells under it.
type Column<'a> = (&'a str, &'a [&'a str]);

/// The widths of columns that each have a header and cells, in `available` cells for their text.
fn widths(columns: &[Column], available: usize) -> Option<Vec<usize>> {
    let cell = |text: &str| Cell {
        spans: vec![Span::raw(text.to_string())],
        ..Cell::default()
    };
    let header: Vec<_> = columns.iter().map(|(header, _)| cell(header)).collect();
    let height = columns.iter().map(|(_, cells)| cells.len()).max();
    let rows: Vec<Vec<_>> = (0..height.unwrap_or(0))
        .map(|row| {
            let texts = columns.iter().map(|(_, cells)| cells.get(row));
            texts.map(|text| cell(text.unwrap_or(&""))).collect()
        })
        .collect();
    column_widths(&metrics(&header, &rows), available)
}

const PROSE: Column = ("Head", &["a long description of the item"]);
const COMPACT: Column = ("Head", &["twelve-chars and-some more-now", "ok"]);

#[test]
fn long_tokens_give_up_width_before_prose_and_prose_before_compact_columns() {
    let url: Column = ("Head", &["https://example.com/very/long/path"]);
    let paths: Column = (
        "Head",
        &["codex-rs/core/src/suggestion.rs:1, codex-rs/core/src/suggestion_tests.rs:1"],
    );
    assert_eq!(widths(&[COMPACT, PROSE], 50), Some(vec![30, 20]));
    assert_eq!(widths(&[PROSE, url], 50), Some(vec![30, 20]));
    assert_eq!(widths(&[PROSE, paths], 50), Some(vec![30, 20]));
}

#[test]
fn a_columns_preferred_floor_keeps_it_readable() {
    let token = "x".repeat(60);
    let long = format!("{token} {}", "y".repeat(19));
    let columns: [Column; 5] = [
        (
            "fifteen letters",
            &["the prose of a cell of forty characters."],
        ),
        ("Header", &["a b c d efgh"]),
        ("Token", &[&long]),
        ("Limit", &["twelve-chars and-some more-now", "ok"]),
        ("Limit", &["twenty-characters-xx nine-more", "ok", "ok"]),
    ];
    // As wide as their floors together, so each is at its own.
    assert_eq!(widths(&columns, 72), Some(vec![16, 12, 16, 12, 16]));
}

#[test]
fn a_grid_gives_up_one_cell_at_a_time() {
    let prose = "words ".repeat(20);
    let token = "t".repeat(90);
    let other = "u".repeat(61);
    // Each column's header and cell, the order it gives way in, its width and its floor.
    let columns: [(Column, usize, usize, usize); 6] = [
        (("Head", &[&prose[..53]]), 1, 53, 16),
        (("Head", &[&token]), 0, 90, 16),
        (("Compact header", &["ok"]), 2, 14, 7),
        (("Head", &[&prose[..47]]), 1, 47, 16),
        (("Head", &[&other]), 0, 61, 16),
        (("Id", &["ok"]), 2, 3, 2),
    ];
    for turn in 0..columns.len() {
        let mut columns = columns;
        columns.rotate_left(turn);
        let texts = columns.map(|(text, ..)| text);
        let mut expected = columns.map(|(_, _, width, _)| width);
        let mut floors = columns.map(|(.., floor)| floor);
        for available in (3 * columns.len()..=expected.iter().sum()).rev() {
            assert_eq!(
                widths(&texts, available),
                Some(expected.to_vec()),
                "{turn}, {available}"
            );
            let next = |floors: &[usize; 6], expected: &[usize; 6]| {
                (0..6)
                    .filter(|&at| expected[at] > floors[at])
                    .min_by_key(|&at| (columns[at].1, usize::MAX - (expected[at] - floors[at])))
            };
            let at = next(&floors, &expected).or_else(|| {
                floors = [3; 6];
                next(&floors, &expected)
            });
            if let Some(at) = at {
                expected[at] -= 1;
            }
        }
        assert_eq!(widths(&texts, 3 * columns.len() - 1), None);
    }
}

#[test]
fn a_huge_token_column_gives_up_its_width_at_once() {
    let huge = "x".repeat(1_000_000);
    let columns: [Column; 2] = [("Head", &[&huge]), ("Limit", &["eight-ch"])];
    assert_eq!(widths(&columns, 24), Some(vec![16, 8]));
    assert_eq!(widths(&columns, 5), None);
}

#[test]
fn a_label_split_by_styles_is_measured_as_it_is_drawn() {
    let source = "| ⚠**\u{fe0f}** | b |\n|---|---|\n| abcdefghijklmno | abcdefghijklmno |\n";
    assert!(!is_grid(&drawn(source, 20)));
}
