//! A table's cells as the parser hands them over, and its drawn lines: a grid, or key and value
//! records when a grid cannot be read.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` and
//! `markdown_render/table_key_value.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: it returns the lines of each row apart, for the writer to draw behind its
//! prefixes. Links, copy annotations and right-to-left layout are left out.

use super::table_width::{
    Cell, Metrics, column_widths, metrics, plain, push, should_draw_records, spans_width, width,
    wrap,
};
use crate::theme::UiTheme;
use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::Span;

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
    rows: Vec<BodyRow>,
    /// The cells of the row being read.
    cells: Vec<Cell>,
    /// That row's source begins or ends with a pipe.
    piped: bool,
}

struct BodyRow {
    cells: Vec<Cell>,
    piped: bool,
}

/// A drawn table.
#[derive(Default)]
pub(super) struct Drawn {
    pub(super) parts: Vec<Part>,
    /// Lines that follow the table and wrap as prose does.
    pub(super) prose: Vec<Cell>,
}

pub(super) enum Part {
    /// The lines of one row: of the header, then of each body row. Records draw none for the
    /// header.
    Row(Vec<Cell>),
    /// The header written as typed, its lines wrapping as prose does.
    Typed(Vec<Cell>),
    /// The line between two rows.
    Rule(Cell),
}

impl Table {
    pub(super) fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            header: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            piped: false,
        }
    }

    pub(super) fn start_row(&mut self, source: &str) {
        let source = source.trim();
        self.piped = source.starts_with('|') || source.ends_with('|');
    }

    pub(super) fn start_cell(&mut self) {
        self.cells.push(Cell::new());
    }

    /// Adds `text` to the open cell.
    pub(super) fn text(&mut self, text: &str, style: Style) {
        if let Some(cell) = self.cells.last_mut() {
            // A cell is one line, whatever an entity decodes to.
            push(cell, &text.replace('\n', " "), style);
        }
    }

    pub(super) fn end_header(&mut self) {
        self.header = std::mem::take(&mut self.cells);
    }

    pub(super) fn end_row(&mut self) {
        let cells = std::mem::take(&mut self.cells);
        self.rows.push(BodyRow {
            cells,
            piped: self.piped,
        });
    }

    /// The table in `room` cells.
    pub(super) fn draw(self, room: usize, theme: &UiTheme) -> Drawn {
        let columns = self.alignments.len();
        let mut drawn = Drawn::default();
        let mut header = self.header;
        header.resize(columns, Cell::new());
        let mut rows = Vec::new();
        let mut spilled = Vec::new();
        let mut body = self.rows.into_iter().peekable();
        while let Some(mut row) = body.next() {
            row.cells.resize(columns, Cell::new());
            if columns > 1 && is_spillover(&row, body.peek()) {
                spilled.push(row.cells.swap_remove(0));
            } else {
                rows.push(row.cells);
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
                    Part::Rule(vec![Span::styled(text, theme.subtle)])
                };
                let row = |cells: &[Cell]| Part::Row(grid_row(cells, &widths, &self.alignments));
                drawn.parts.push(row(&header));
                drawn.parts.push(rule("━"));
                for (index, cells) in rows.iter().enumerate() {
                    if index > 0 {
                        drawn.parts.push(rule("─"));
                    }
                    drawn.parts.push(row(cells));
                }
            }
            // A header alone has no records to draw.
            _ if rows.is_empty() => {
                let typed = pipes(&header, &self.alignments, theme);
                drawn.parts.push(Part::Typed(typed));
            }
            _ => {
                let compact = metrics.iter().all(Metrics::is_compact);
                let records = Records::new(&header, compact, room, theme);
                drawn.parts.push(Part::Row(Vec::new()));
                for (index, cells) in rows.iter().enumerate() {
                    if index > 0 {
                        let rule = "─".repeat(room);
                        drawn
                            .parts
                            .push(Part::Rule(vec![Span::styled(rule, theme.subtle)]));
                    }
                    drawn.parts.push(Part::Row(records.draw(cells)));
                }
            }
        }
        drawn.prose.extend(spilled);
        drawn
    }
}

/// The lines of one row of a grid. A line ends with its last cell that has text.
fn grid_row(cells: &[Cell], widths: &[usize], alignments: &[Alignment]) -> Vec<Cell> {
    let wrapped: Vec<Vec<Cell>> = cells
        .iter()
        .zip(widths)
        .map(|(cell, &width)| wrap(cell, width))
        .collect();
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
    (0..height)
        .map(|at| {
            let mut line = Cell::new();
            let has_text = |cell: &Vec<Cell>| cell.get(at).is_some_and(|row| !row.is_empty());
            let Some(last) = wrapped.iter().rposition(has_text) else {
                return line;
            };
            // The cells owed before the next text.
            let mut space = 0;
            for (column, &width) in widths.iter().enumerate().take(last + 1) {
                let text = wrapped[column].get(at).map_or(&[][..], Vec::as_slice);
                let free = width.saturating_sub(spans_width(text));
                let left = match alignments[column] {
                    Alignment::Left | Alignment::None => 0,
                    Alignment::Center => free / 2,
                    Alignment::Right => free,
                };
                space += CELL_PADDING + left;
                line.push(Span::raw(" ".repeat(space)));
                line.extend_from_slice(text);
                space = free - left + CELL_PADDING + COLUMN_GAP;
            }
            line
        })
        .collect()
}

/// Draws a row as a label and a value for each column.
struct Records<'a> {
    header: &'a [Cell],
    /// The widest label.
    label_width: usize,
    /// Values sit beside their labels, not under them.
    aligned: bool,
    room: usize,
    label: Style,
}

impl<'a> Records<'a> {
    fn new(header: &'a [Cell], compact: bool, room: usize, theme: &UiTheme) -> Self {
        let label_width = header.iter().map(|cell| spans_width(cell)).max();
        let label_width = label_width.unwrap_or(0);
        let value_width = if compact { 12 } else { 24 };
        Self {
            header,
            label_width,
            aligned: FIELD_PADDING + label_width + FIELD_GAP + value_width <= room,
            room,
            label: theme.item_card_body.patch(theme.markdown.strong),
        }
    }

    fn draw(&self, cells: &[Cell]) -> Vec<Cell> {
        let mut lines = Vec::new();
        let padding = |cells: usize| Span::raw(" ".repeat(cells));
        for (header, value) in self.header.iter().zip(cells) {
            let label = vec![Span::styled(plain(header), self.label)];
            if self.aligned {
                let indent = FIELD_PADDING + self.label_width + FIELD_GAP;
                let room = self.room.saturating_sub(indent).max(1);
                for (index, value) in wrap(value, room).into_iter().enumerate() {
                    let mut line = if index == 0 {
                        let gap = self.label_width - width(&plain(&label)) + FIELD_GAP;
                        let mut line = vec![padding(FIELD_PADDING)];
                        line.extend(label.clone());
                        line.push(padding(gap));
                        line
                    } else {
                        vec![padding(indent)]
                    };
                    line.extend(value);
                    lines.push(line);
                }
            } else {
                let under = |indent: usize, text: &[Span<'static>]| {
                    let room = self.room.saturating_sub(indent).max(1);
                    wrap(text, room).into_iter().map(move |row| {
                        let mut line = vec![padding(indent)];
                        line.extend(row);
                        line
                    })
                };
                lines.extend(under(FIELD_PADDING, &label));
                lines.extend(under(STACKED_INDENT, value));
            }
        }
        lines
    }
}

/// The header and delimiter rows as they would be typed.
fn pipes(header: &[Cell], alignments: &[Alignment], theme: &UiTheme) -> Vec<Cell> {
    let body = theme.item_card_body;
    let mut row = vec![Span::styled("|", body)];
    for cell in header {
        row.push(Span::styled(" ", body));
        row.extend(cell.iter().map(|span| {
            let text = span.content.replace('|', "\\|");
            Span::styled(text, span.style)
        }));
        row.push(Span::styled(" |", body));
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
    vec![row, vec![Span::styled(format!("|{delimiter}"), body)]]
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
