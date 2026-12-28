//! What the selected cells of a table copy as, whichever way the table is drawn.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_copy/table.rs` at commit 52baeae2e1
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: a drawn line says where its cells' bytes
//! are, a pipe is escaped, and rules selected alone copy nothing. Rectangles and right-to-left
//! layout are left out.

use super::{CopyLine, LineCopy, Runs, SelectedLine, rebuild};
use pulldown_cmark::Alignment;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

/// The annotation of one drawn line of a table.
pub(crate) struct TableLine {
    pub(crate) prefixes: LineCopy,
    /// One for each column. Its allocation is also what tells a table from the next.
    pub(crate) alignments: Arc<[Alignment]>,
    /// None on a line between rows.
    pub(crate) fragments: Vec<Fragment>,
}

/// A piece of a cell's text on a drawn line.
pub(crate) struct Fragment {
    /// Its bytes of the line, behind the list marker.
    pub(crate) drawn: Range<usize>,
    /// 0 is the header, which the labels of records are part of.
    pub(crate) row: usize,
    pub(crate) column: usize,
    /// The whole cell, unwrapped.
    pub(crate) cell: Arc<CellText>,
    /// Where in `cell` the piece starts.
    pub(crate) at: usize,
}

/// A cell's text and its inline styles.
pub(crate) struct CellText {
    pub(crate) text: String,
    pub(crate) runs: Runs,
}

/// What the selected lines of one table copy as.
pub(super) enum TableCopy {
    /// The text of the only cell selected.
    Cell(String),
    /// A pipe table, whose header cells are empty unless they were selected.
    Table(String),
}

/// The text of each selected cell, by row and column, with the selected ranges of it.
type Cells<'a> = BTreeMap<(usize, usize), (&'a CellText, Vec<Range<usize>>)>;

pub(super) fn copied(
    table: &TableLine,
    lines: &[&SelectedLine<'_>],
    markdown: bool,
) -> Option<TableCopy> {
    let mut cells = Cells::new();
    let mut rule = false;
    for line in lines {
        let Some(CopyLine::Table(annotation)) = line.copy else {
            continue;
        };
        let selected = line.body().1;
        rule |= annotation.fragments.is_empty() && !selected.is_empty();
        for fragment in &annotation.fragments {
            let start = selected.start.max(fragment.drawn.start);
            let end = selected.end.min(fragment.drawn.end);
            // An empty cell is selected with the place it would be drawn at.
            if start < end || start == end && fragment.drawn.is_empty() {
                let from = fragment.at + start - fragment.drawn.start;
                let cell = cells.entry((fragment.row, fragment.column));
                let (_, ranges) = cell.or_insert((&fragment.cell, Vec::new()));
                ranges.push(from..from + (end - start));
            }
        }
    }
    // One cell copies as its own text, outside any pipe table.
    let standalone = cells.len() == 1 && !rule;
    let mut cells = cells.into_iter().map(|(key, (cell, ranges))| {
        let parts: Vec<_> = join(&cell.text, ranges)
            .into_iter()
            .map(|range| {
                if markdown {
                    rebuild::inline(&cell.text, &cell.runs, range, !standalone)
                } else {
                    cell.text[range].to_string()
                }
            })
            .collect();
        (key, parts.join(" "))
    });
    if standalone {
        let (_, text) = cells.next()?;
        return (!text.is_empty()).then_some(TableCopy::Cell(text));
    }
    let columns = table.alignments.len();
    let mut rows = BTreeMap::new();
    for ((row, column), text) in cells {
        rows.entry(row)
            .or_insert_with(|| vec![String::new(); columns])[column] = if markdown {
            // Already escaped.
            text
        } else {
            text.replace('|', "\\|")
        };
    }
    if rows.is_empty() {
        return None;
    }
    rows.entry(0)
        .or_insert_with(|| vec![String::new(); columns]);
    let mut out: Vec<String> = rows
        .values()
        .map(|cells| format!("| {} |", cells.join(" | ")))
        .collect();
    out.insert(1, delimiter_row(&table.alignments));
    Some(TableCopy::Table(out.join("\n")))
}

/// The row under a pipe table's header.
pub(crate) fn delimiter_row(alignments: &[Alignment]) -> String {
    let columns = alignments.iter().map(|alignment| match alignment {
        Alignment::None => "---|",
        Alignment::Left => ":---|",
        Alignment::Center => ":---:|",
        Alignment::Right => "---:|",
    });
    std::iter::once("|").chain(columns).collect()
}

/// The selected parts of a cell. Parts with only the spaces a wrap dropped between them, and the
/// repeats of a record's label, join into one; nothing unselected comes back.
fn join(cell: &str, mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|range| range.start);
    ranges.dedup_by(|next, last| {
        let joins = next.start <= last.end || cell[last.end..next.start].trim().is_empty();
        if joins {
            last.end = last.end.max(next.end);
        }
        joins
    });
    ranges
}

#[cfg(test)]
mod tests;
