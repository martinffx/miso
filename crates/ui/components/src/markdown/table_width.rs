//! How wide a table's columns are, and its cells wrapped to them, measured by grapheme as rows are
//! drawn.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` and
//! `markdown_render/table_key_value.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: cells are spans, wrapped at spaces only, and widths are of graphemes.

use ratatui::style::Style;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A cell's styled text, on one line.
pub(super) type Cell = Vec<Span<'static>>;

/// The narrowest a grid's column gets.
const MIN_COLUMN_WIDTH: usize = 3;

/// The cells `text` takes as it is drawn.
pub(super) fn width(text: &str) -> usize {
    text.graphemes(true).map(UnicodeWidthStr::width).sum()
}

pub(super) fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| width(&span.content)).sum()
}

pub(super) fn plain(cell: &[Span<'_>]) -> String {
    cell.iter().map(|span| span.content.as_ref()).collect()
}

/// Adds `text` to the last span when that has the same style, so a grapheme is not split.
pub(super) fn push(spans: &mut Cell, text: &str, style: Style) {
    match spans.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(text),
        _ => spans.push(Span::styled(text.to_string(), style)),
    }
}

/// `cell` in rows of at most `max` cells, broken after spaces where it can be, without the spaces
/// that end a row. A grapheme wider than `max` has a row to itself. Each row is the text of the
/// cell from the byte it comes with.
pub(super) fn wrap(cell: &[Span<'_>], max: usize) -> Vec<(usize, Cell)> {
    let graphemes: Vec<(&str, Style)> = cell
        .iter()
        .flat_map(|span| span.content.graphemes(true).map(|g| (g, span.style)))
        .collect();
    let mut rows = Vec::new();
    let mut row: Vec<(&str, Style)> = Vec::new();
    let mut used = 0;
    // The bytes of the cell in front of the row, and those read.
    let (mut start, mut read) = (0, 0);
    let mut end_row = |row: &mut Vec<(&str, Style)>, start: usize| {
        let kept = row
            .iter()
            .rposition(|(g, _)| *g != " ")
            .map_or(0, |at| at + 1);
        let mut spans = Cell::new();
        for (grapheme, style) in row.drain(..).take(kept) {
            push(&mut spans, grapheme, style);
        }
        rows.push((start, spans));
    };
    // Each word goes with the spaces after it.
    for word in graphemes.chunk_by(|(a, _), (b, _)| *a != " " || *b == " ") {
        let letters = word.iter().take_while(|(g, _)| *g != " ");
        let letters_width: usize = letters.map(|(g, _)| g.width()).sum();
        if used > 0 && used + letters_width > max {
            end_row(&mut row, start);
            used = 0;
        }
        for &(grapheme, style) in word {
            if used > 0 && used + grapheme.width() > max {
                if grapheme == " " {
                    // Whatever follows, even with no width, starts the next row: a row with a
                    // space left out of its middle would not be the cell's text.
                    used = max + 1;
                    read += grapheme.len();
                    continue;
                }
                end_row(&mut row, start);
                used = 0;
            }
            if row.is_empty() {
                start = read;
            }
            read += grapheme.len();
            row.push((grapheme, style));
            used += grapheme.width();
        }
    }
    end_row(&mut row, start);
    rows
}

/// What a column holds, which decides which gives up width first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Long tokens, such as paths, URLs and hashes.
    TokenHeavy,
    /// Prose.
    Narrative,
    /// Short values, such as counts and states.
    Compact,
}

#[derive(Clone, Debug)]
pub(super) struct Metrics {
    /// The widest cell, the header's included.
    pub(super) max_width: usize,
    pub(super) header_token_width: usize,
    pub(super) body_token_width: usize,
    pub(super) kind: Kind,
}

impl Metrics {
    pub(super) fn is_compact(&self) -> bool {
        self.kind == Kind::Compact
    }
}

/// The metrics of each column of `header`, whose `rows` are as long.
pub(super) fn metrics(header: &[Cell], rows: &[Vec<Cell>]) -> Vec<Metrics> {
    header
        .iter()
        .enumerate()
        .map(|(column, head)| {
            let head = plain(head);
            let mut max_width = width(&head);
            let (mut body_token_width, mut tokens, mut long_tokens) = (0, 0, 0);
            let (mut filled, mut filled_width) = (0, 0);
            for row in rows {
                let text = plain(&row[column]);
                max_width = max_width.max(width(&text));
                let before = tokens;
                for token in text.split_whitespace() {
                    let token = width(token);
                    body_token_width = body_token_width.max(token);
                    long_tokens += usize::from(token >= 20);
                    tokens += 1;
                }
                if tokens > before {
                    filled += 1;
                    filled_width += width(&text);
                }
            }
            // A column with nothing under its header is judged by the header.
            let (words, cell_width) = if filled == 0 {
                (head.split_whitespace().count() as f64, width(&head) as f64)
            } else {
                let cells = f64::from(filled);
                (tokens as f64 / cells, filled_width as f64 / cells)
            };
            let kind = if long_tokens > 0 && long_tokens >= tokens - long_tokens {
                Kind::TokenHeavy
            } else if words >= 4.0 || cell_width >= 28.0 {
                Kind::Narrative
            } else {
                Kind::Compact
            };
            Metrics {
                max_width,
                header_token_width: head.split_whitespace().map(width).max().unwrap_or(0),
                body_token_width,
                kind,
            }
        })
        .collect()
}

/// The width a column keeps while others can still give some up.
pub(super) fn preferred_floor(column: &Metrics) -> usize {
    let target = match column.kind {
        Kind::Narrative | Kind::TokenHeavy => 16,
        Kind::Compact => column
            .header_token_width
            .max(column.body_token_width.min(16)),
    };
    target.max(MIN_COLUMN_WIDTH).min(column.max_width)
}

/// Each column's width in a grid with `available` cells for text, or `None` when even the
/// narrowest columns do not fit.
pub(super) fn column_widths(columns: &[Metrics], available: usize) -> Option<Vec<usize>> {
    if available < columns.len() * MIN_COLUMN_WIDTH {
        return None;
    }
    let mut widths: Vec<usize> = columns
        .iter()
        .map(|column| column.max_width.max(MIN_COLUMN_WIDTH))
        .collect();
    let mut floors: Vec<usize> = columns.iter().map(preferred_floor).collect();
    let floor_total: usize = floors.iter().sum();
    if floor_total > available {
        let minimums = vec![MIN_COLUMN_WIDTH; floors.len()];
        shrink_columns(&mut floors, &minimums, columns, floor_total - available);
    }
    let total: usize = widths.iter().sum();
    if total > available && shrink_columns(&mut widths, &floors, columns, total - available) > 0 {
        return None;
    }
    Some(widths)
}

/// Takes `amount` cells from `widths` down to `floors`, token-heavy columns first and compact ones
/// last, the columns with most to spare before the others. Returns what it could not take.
pub(super) fn shrink_columns(
    widths: &mut [usize],
    floors: &[usize],
    columns: &[Metrics],
    mut amount: usize,
) -> usize {
    for kind in [Kind::TokenHeavy, Kind::Narrative, Kind::Compact] {
        let of_kind: Vec<usize> = (0..widths.len())
            .filter(|&at| columns[at].kind == kind)
            .collect();
        let spare = |widths: &[usize], at: usize| widths[at].saturating_sub(floors[at]);
        let total: usize = of_kind.iter().map(|&at| spare(widths, at)).sum();
        let taken = amount.min(total);
        if taken == 0 {
            continue;
        }
        // The least spare every column can be left with and give up no more than `taken`.
        let mut low = 0;
        let mut high = of_kind
            .iter()
            .map(|&at| spare(widths, at))
            .max()
            .unwrap_or(0);
        while low < high {
            let cap = low + (high - low) / 2;
            let removed: usize = of_kind
                .iter()
                .map(|&at| spare(widths, at).saturating_sub(cap))
                .sum();
            if removed > taken {
                low = cap + 1;
            } else {
                high = cap;
            }
        }
        let mut remainder = taken;
        for &at in &of_kind {
            let cut = spare(widths, at).saturating_sub(low);
            widths[at] -= cut;
            remainder -= cut;
        }
        for &at in &of_kind {
            if remainder > 0 && spare(widths, at) == low {
                widths[at] -= 1;
                remainder -= 1;
            }
        }
        amount -= taken;
    }
    amount
}

/// Whether enough rows of a grid with `widths` would read badly: a value broken apart, or prose
/// stacked into tall strips.
pub(super) fn should_draw_records(
    rows: &[Vec<Cell>],
    widths: &[usize],
    columns: &[Metrics],
) -> bool {
    let cramped = |row: &&Vec<Cell>| {
        let cells = || row.iter().zip(widths).zip(columns);
        let fragmented = cells().any(|((cell, &room), column)| {
            let broken = || {
                plain(cell)
                    .split_whitespace()
                    .any(|token| width(token) > room)
            };
            match column.kind {
                Kind::Compact => broken(),
                Kind::TokenHeavy => room < 12 && broken(),
                Kind::Narrative => false,
            }
        });
        let heights: Vec<_> = cells()
            .filter(|(_, column)| column.kind != Kind::Compact)
            .map(|((cell, &room), column)| (column.kind, room, wrap(cell, room).len()))
            .collect();
        fragmented
            || heights.iter().filter(|(_, _, height)| *height >= 4).count() >= 2
            || heights
                .iter()
                .any(|&(kind, room, height)| kind == Kind::Narrative && room < 12 && height >= 7)
    };
    let affected = rows.iter().filter(cramped).count();
    let threshold = if rows.len() == 1 {
        1
    } else {
        2.max(rows.len().div_ceil(3))
    };
    !rows.is_empty() && affected >= threshold
}
