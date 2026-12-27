//! A table's cells as the parser hands them over, and its drawn lines: a grid, or key and value
//! records when a grid cannot be read.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` and
//! `markdown_render/table_key_value.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: it returns the lines of each row apart, for the writer to draw behind its
//! prefixes, each saying where its cells' text is. Links and right-to-left layout are left out.

use super::table_width::{
    Cell, Metrics, column_widths, metrics, plain, push, should_draw_records, spans_width, width,
    wrap,
};
use crate::markdown::copy::{CellText, Fragment, Marks, Runs, push_run};
use crate::theme::UiTheme;
use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::Span;
use std::sync::Arc;

/// The cells between two columns, and on each side of a column's text.
const COLUMN_GAP: usize = 2;
const CELL_PADDING: usize = 1;
/// In a record: in front of a label, between it and its value, and in front of a stacked value.
const FIELD_PADDING: usize = 1;
const FIELD_GAP: usize = 2;
const STACKED_INDENT: usize = 2;

/// A table being read.
pub(super) struct Table {
    alignments: Vec<Alignment>,
    header: Vec<Cell>,
    header_runs: Vec<Runs>,
    rows: Vec<BodyRow>,
    /// The cells of the row being read, and the inline styles of each.
    cells: Vec<Cell>,
    runs: Vec<Runs>,
    /// The bytes of the last of those cells.
    len: usize,
    /// That row's source begins or ends with a pipe.
    piped: bool,
}

struct BodyRow {
    cells: Vec<Cell>,
    runs: Vec<Runs>,
    piped: bool,
}

/// A drawn table.
pub(super) struct Drawn {
    pub(super) alignments: Arc<[Alignment]>,
    pub(super) parts: Vec<Part>,
    /// Lines that follow the table and wrap as prose does.
    pub(super) prose: Vec<(Cell, Runs)>,
}

pub(super) enum Part {
    /// The lines of one row: of the header, then of each body row. Records draw none for the
    /// header.
    Row(Vec<DrawnLine>),
    /// The header written as typed, its lines wrapping as prose does.
    Typed(Vec<DrawnLine>),
    /// The line between two rows.
    Rule(DrawnLine),
}

/// A drawn line, and where its cells' text is in it.
#[derive(Default)]
pub(super) struct DrawnLine {
    pub(super) spans: Cell,
    pub(super) fragments: Vec<Fragment>,
    /// The bytes of `spans`.
    len: usize,
}

impl DrawnLine {
    /// A line with no cell's text.
    fn rule(text: String, style: Style) -> Self {
        let mut line = Self::default();
        line.add(Span::styled(text, style));
        line
    }

    fn add(&mut self, span: Span<'static>) {
        self.len += span.content.len();
        self.spans.push(span);
    }

    /// Adds `spans`, the text of the cell of `source` from its byte `at`.
    fn add_cell(&mut self, spans: &[Span<'static>], source: &CellSource, at: usize) {
        let len: usize = spans.iter().map(|span| span.content.len()).sum();
        if len > 0 || source.text.text.is_empty() {
            self.fragments.push(Fragment {
                drawn: self.len..self.len + len,
                row: source.row,
                column: source.column,
                cell: Arc::clone(&source.text),
                at,
            });
        }
        for span in spans {
            self.add(span.clone());
        }
    }
}

/// A cell being drawn, piece by piece.
struct CellSource {
    row: usize,
    column: usize,
    text: Arc<CellText>,
}

impl CellSource {
    fn new(row: usize, column: usize, cell: &[Span<'_>], runs: &[Runs]) -> Self {
        let text = CellText {
            text: plain(cell),
            runs: runs.get(column).cloned().unwrap_or_default(),
        };
        Self {
            row,
            column,
            text: Arc::new(text),
        }
    }
}

impl Table {
    pub(super) fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            header: Vec::new(),
            header_runs: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            runs: Vec::new(),
            len: 0,
            piped: false,
        }
    }

    pub(super) fn start_row(&mut self, source: &str) {
        let source = source.trim();
        self.piped = source.starts_with('|') || source.ends_with('|');
    }

    pub(super) fn start_cell(&mut self) {
        self.cells.push(Cell::new());
        self.runs.push(Runs::new());
        self.len = 0;
    }

    /// Adds `text` to the open cell.
    pub(super) fn text(&mut self, text: &str, style: Style, marks: &Marks) {
        if let (Some(cell), Some(runs)) = (self.cells.last_mut(), self.runs.last_mut()) {
            let start = self.len;
            self.len += text.len();
            push_run(runs, start..self.len, marks);
            // A cell is one line, whatever an entity decodes to.
            push(cell, &text.replace('\n', " "), style);
        }
    }

    pub(super) fn end_header(&mut self) {
        self.header = std::mem::take(&mut self.cells);
        self.header_runs = std::mem::take(&mut self.runs);
    }

    pub(super) fn end_row(&mut self) {
        let cells = std::mem::take(&mut self.cells);
        self.rows.push(BodyRow {
            cells,
            runs: std::mem::take(&mut self.runs),
            piped: self.piped,
        });
    }

    /// The table in `room` cells.
    pub(super) fn draw(self, room: usize, theme: &UiTheme) -> Drawn {
        let columns = self.alignments.len();
        let mut drawn = Drawn {
            alignments: self.alignments.as_slice().into(),
            parts: Vec::new(),
            prose: Vec::new(),
        };
        let mut header = self.header;
        header.resize(columns, Cell::new());
        let header_runs = self.header_runs;
        let mut rows = Vec::new();
        let mut row_runs = Vec::new();
        let mut spilled = Vec::new();
        let mut body = self.rows.into_iter().peekable();
        while let Some(mut row) = body.next() {
            row.cells.resize(columns, Cell::new());
            if columns > 1 && is_spillover(&row, body.peek()) {
                let runs = row.runs.into_iter().next().unwrap_or_default();
                spilled.push((row.cells.swap_remove(0), runs));
            } else {
                rows.push(row.cells);
                row_runs.push(row.runs);
            }
        }

        let metrics = metrics(&header, &rows);
        let reserved = columns.saturating_sub(1) * COLUMN_GAP + columns * 2 * CELL_PADDING;
        let widths = column_widths(&metrics, room.saturating_sub(reserved));
        let strong = theme.markdown.strong;
        match widths {
            Some(widths) if !should_draw_records(&rows, &widths, &metrics) => {
                for cell in &mut header {
                    for span in cell {
                        span.style = span.style.patch(strong);
                    }
                }
                let rule = |line: &str| {
                    let columns: Vec<_> = widths
                        .iter()
                        .map(|width| line.repeat(width + 2 * CELL_PADDING))
                        .collect();
                    let text = columns.join(&" ".repeat(COLUMN_GAP));
                    Part::Rule(DrawnLine::rule(text, theme.subtle))
                };
                let row = |row: usize, cells: &[Cell], runs: &[Runs]| {
                    Part::Row(grid_row(row, cells, runs, &widths, &self.alignments))
                };
                drawn.parts.push(row(0, &header, &header_runs));
                drawn.parts.push(rule("━"));
                for (index, cells) in rows.iter().enumerate() {
                    if index > 0 {
                        drawn.parts.push(rule("─"));
                    }
                    drawn.parts.push(row(index + 1, cells, &row_runs[index]));
                }
            }
            // A header alone has no records to draw.
            _ if rows.is_empty() => {
                let typed = pipes(&header, &header_runs, &self.alignments, theme);
                drawn.parts.push(Part::Typed(typed));
            }
            _ => {
                let compact = metrics.iter().all(Metrics::is_compact);
                let records = Records::new((&header, &header_runs), compact, room, theme);
                drawn.parts.push(Part::Row(Vec::new()));
                for (index, cells) in rows.iter().enumerate() {
                    if index > 0 {
                        let rule = "─".repeat(room);
                        drawn
                            .parts
                            .push(Part::Rule(DrawnLine::rule(rule, theme.subtle)));
                    }
                    let lines = records.draw(index + 1, cells, &row_runs[index]);
                    drawn.parts.push(Part::Row(lines));
                }
            }
        }
        drawn.prose.extend(spilled);
        drawn
    }
}

/// The lines of one row of a grid. A line ends with its last cell that has text.
fn grid_row(
    row: usize,
    cells: &[Cell],
    runs: &[Runs],
    widths: &[usize],
    alignments: &[Alignment],
) -> Vec<DrawnLine> {
    let wrapped: Vec<Vec<(usize, Cell)>> = cells
        .iter()
        .zip(widths)
        .map(|(cell, &width)| wrap(cell, width))
        .collect();
    let sources: Vec<CellSource> = cells
        .iter()
        .enumerate()
        .map(|(column, cell)| CellSource::new(row, column, cell, runs))
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    (0..height)
        .map(|at| {
            let mut line = DrawnLine::default();
            let has_text =
                |cell: &Vec<(usize, Cell)>| cell.get(at).is_some_and(|(_, row)| !row.is_empty());
            let Some(last) = wrapped.iter().rposition(has_text) else {
                // A row of empty cells is one blank line, which stands for the first.
                if let Some(first) = sources.first() {
                    line.add_cell(&[], first, 0);
                }
                return line;
            };
            // The cells owed before the next text.
            let mut space = 0;
            for (column, &width) in widths.iter().enumerate().take(last + 1) {
                let (start, text) = wrapped[column]
                    .get(at)
                    .map_or((0, &[][..]), |(start, row)| (*start, row.as_slice()));
                let free = width.saturating_sub(spans_width(text));
                let left = match alignments[column] {
                    Alignment::Left | Alignment::None => 0,
                    Alignment::Center => free / 2,
                    Alignment::Right => free,
                };
                space += CELL_PADDING + left;
                line.add(Span::raw(" ".repeat(space)));
                if !text.is_empty() {
                    line.add_cell(text, &sources[column], start);
                }
                space = free - left + CELL_PADDING + COLUMN_GAP;
            }
            line
        })
        .collect()
}

/// Draws a row as a label and a value for each column.
struct Records<'a> {
    header: &'a [Cell],
    header_runs: &'a [Runs],
    /// The widest label.
    label_width: usize,
    /// Values sit beside their labels, not under them.
    aligned: bool,
    room: usize,
    label: Style,
}

impl<'a> Records<'a> {
    fn new(
        (header, header_runs): (&'a [Cell], &'a [Runs]),
        compact: bool,
        room: usize,
        theme: &UiTheme,
    ) -> Self {
        // Joined, as a label is drawn: styles can split what U+FE0F widens.
        let label_width = header.iter().map(|cell| width(&plain(cell))).max();
        let label_width = label_width.unwrap_or(0);
        let value_width = if compact { 12 } else { 24 };
        Self {
            header,
            header_runs,
            label_width,
            aligned: FIELD_PADDING + label_width + FIELD_GAP + value_width <= room,
            room,
            label: theme.item_card_body.patch(theme.markdown.strong),
        }
    }

    fn draw(&self, row: usize, cells: &[Cell], runs: &[Runs]) -> Vec<DrawnLine> {
        let mut lines = Vec::new();
        let padding = |cells: usize| Span::raw(" ".repeat(cells));
        for (column, (header, value)) in self.header.iter().zip(cells).enumerate() {
            let label = vec![Span::styled(plain(header), self.label)];
            let label_source = CellSource::new(0, column, header, self.header_runs);
            let value_source = CellSource::new(row, column, value, runs);
            if self.aligned {
                let indent = FIELD_PADDING + self.label_width + FIELD_GAP;
                let room = self.room.saturating_sub(indent).max(1);
                for (index, (start, value)) in wrap(value, room).into_iter().enumerate() {
                    let mut line = DrawnLine::default();
                    if index == 0 {
                        let gap = self.label_width - width(&plain(&label)) + FIELD_GAP;
                        line.add(padding(FIELD_PADDING));
                        line.add_cell(&label, &label_source, 0);
                        line.add(padding(gap));
                    } else {
                        line.add(padding(indent));
                    }
                    line.add_cell(&value, &value_source, start);
                    lines.push(line);
                }
            } else {
                let mut under = |indent: usize, text: &[Span<'static>], source: &CellSource| {
                    let room = self.room.saturating_sub(indent).max(1);
                    for (start, row) in wrap(text, room) {
                        let mut line = DrawnLine::default();
                        line.add(padding(indent));
                        line.add_cell(&row, source, start);
                        lines.push(line);
                    }
                };
                under(FIELD_PADDING, &label, &label_source);
                under(STACKED_INDENT, value, &value_source);
            }
        }
        lines
    }
}

/// The header and delimiter rows as they would be typed.
fn pipes(
    header: &[Cell],
    runs: &[Runs],
    alignments: &[Alignment],
    theme: &UiTheme,
) -> Vec<DrawnLine> {
    let body = theme.item_card_body;
    let mut row = DrawnLine::default();
    row.add(Span::styled("|", body));
    for (column, cell) in header.iter().enumerate() {
        row.add(Span::styled(" ", body));
        let source = CellSource::new(0, column, cell, runs);
        if source.text.text.is_empty() {
            row.add_cell(&[], &source, 0);
        }
        let mut at = 0;
        for span in cell {
            // The backslash of an escaped pipe is drawn, and is no part of the cell.
            for (index, part) in span.content.split('|').enumerate() {
                let part = if index == 0 {
                    part.to_string()
                } else {
                    row.add(Span::styled("\\", span.style));
                    format!("|{part}")
                };
                let len = part.len();
                row.add_cell(&[Span::styled(part, span.style)], &source, at);
                at += len;
            }
        }
        row.add(Span::styled(" |", body));
    }
    let delimiter: String = alignments
        .iter()
        .map(|alignment| match alignment {
            Alignment::None => "---|",
            Alignment::Left => ":---|",
            Alignment::Center => ":---:|",
            Alignment::Right => "---:|",
        })
        .collect();
    vec![row, DrawnLine::rule(format!("|{delimiter}"), body)]
}

/// Whether a row is a paragraph or HTML that the parser took into the table: only its first cell
/// has text, and it was written without pipes or reads like HTML.
fn is_spillover(row: &BodyRow, next: Option<&BodyRow>) -> bool {
    let Some(text) = only_first(&row.cells) else {
        return false;
    };
    if !row.piped || looks_like_html(&text) {
        return true;
    }
    let text = text.trim();
    if !text.ends_with(':') {
        return false;
    }
    // A label that introduces the HTML after it.
    match next {
        Some(next) => only_first(&next.cells).is_some_and(|text| looks_like_html(&text)),
        None => text
            .trim_end_matches(':')
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case("html")),
    }
}

/// The first cell's text, when it alone has any.
fn only_first(cells: &[Cell]) -> Option<String> {
    let (first, rest) = cells.split_first()?;
    let blank = |cell: &Cell| plain(cell).trim().is_empty();
    (!blank(first) && rest.iter().all(blank)).then(|| plain(first))
}

fn looks_like_html(text: &str) -> bool {
    text.match_indices('<').any(|(at, _)| {
        let tag = &text[at + 1..];
        let tag = tag.strip_prefix(['/', '!']).unwrap_or(tag);
        tag.starts_with(|c: char| c.is_ascii_alphabetic()) && tag.contains('>')
    })
}

#[cfg(test)]
mod tests;
