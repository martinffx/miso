//! Wrapped text with the source positions behind each drawn cell.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/text.rs` and `text_logical.rs` at
//! commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it lays out Miso's
//! logical lines and takes its rows from their wrap, so none are rebuilt from wrapped output, and
//! positions are exposed as offsets and cells. Painting, links, bidi, tab stops, images, tables and
//! disclosure are left out.
//!
//! An offset is a byte position in the lines' source, a hard break between each two. Gutters,
//! padding and soft wraps are only ever drawn, so no range of that source holds them.
//!
//! A position also survives another width, as a line's number and the characters into the lines of
//! that number. A table row is drawn in other lines there, so a `Place` inside one holds its width.

use crate::markdown::copy::{CopyLine, SelectedLine};
use crate::projection::LogicalLine;
use crate::text::width;
use ratatui::text::Line;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Whether each byte of `text` is a character of one cell.
fn is_plain(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}

/// A [`SelectedLine`] with a text of its own.
pub(super) struct KeptLine {
    pub(super) newlines: usize,
    source: String,
    range: Range<usize>,
    copy: Option<Arc<CopyLine>>,
}

impl KeptLine {
    pub(super) fn selected(&self) -> SelectedLine<'_> {
        SelectedLine {
            newlines: self.newlines,
            source: &self.source,
            range: self.range.clone(),
            copy: self.copy.as_deref(),
        }
    }
}

/// Logical lines wrapped to one width. A copy shares its rows, so copying costs little.
#[derive(Clone)]
pub(crate) struct TextLayout {
    /// The lines' source, a hard break between each two.
    text: String,
    lines: Vec<SourceLine>,
    /// The width they are wrapped to.
    width: u16,
    rows: Vec<Arc<Line<'static>>>,
    /// What each row of `rows` shows.
    sources: Vec<RowSource>,
    /// The cells the longest row takes, gutter included.
    widest: usize,
}

#[derive(Clone)]
struct SourceLine {
    /// Where it starts in `text`.
    start: usize,
    /// Never lower than the line before's.
    number: usize,
    copy: Option<Arc<CopyLine>>,
}

#[derive(Clone)]
struct RowSource {
    /// The cell where the source starts, after the gutter.
    column: usize,
    range: Range<usize>,
}

impl TextLayout {
    pub(crate) fn new(lines: Vec<LogicalLine>, width: u16) -> Self {
        let mut layout = Self {
            text: String::new(),
            lines: Vec::new(),
            width,
            rows: Vec::new(),
            sources: Vec::new(),
            widest: 0,
        };
        layout.append(lines);
        layout
    }

    /// Adds `lines` under those it has, as if all were laid out together.
    pub(super) fn append(&mut self, lines: impl IntoIterator<Item = LogicalLine>) {
        for mut line in lines {
            let index = self.lines.len();
            if index > 0 {
                self.text.push('\n');
            }
            let start = self.text.len();
            self.lines.push(SourceLine {
                start,
                number: line.number(index),
                copy: line.copy.take().map(Arc::from),
            });
            self.text.push_str(&line.source());
            for row in line.mapped_rows(self.width) {
                // Grapheme by grapheme, as the cells are drawn: a whole string's width joins
                // some pairs, such as Arabic lam-alef, into one cell.
                let shown = &self.text[start..][row.source.clone()];
                let cells = if is_plain(shown) {
                    shown.len()
                } else {
                    width(shown)
                };
                self.widest = self.widest.max(row.gutter_width + cells);
                self.sources.push(RowSource {
                    column: row.gutter_width,
                    range: start + row.source.start..start + row.source.end,
                });
                self.rows.push(Arc::new(row.line));
            }
        }
    }

    /// The drawn rows.
    pub(crate) fn rows(&self) -> &[Arc<Line<'static>>] {
        &self.rows
    }

    /// The source in a range of offsets: hard breaks are newlines, and soft wraps are not in it.
    pub(crate) fn text(&self, range: Range<usize>) -> &str {
        &self.text[range]
    }

    /// The lines a range of offsets reaches, each with the part of its source in the range.
    pub(crate) fn selected_lines(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = SelectedLine<'_>> {
        let first = self.line_at(range.start);
        let last = self.line_at(range.end);
        let lines = self.lines.iter().enumerate().take(last + 1).skip(first);
        lines.map(move |(index, line)| {
            let end = self.end_of(index);
            SelectedLine {
                newlines: usize::from(index > first),
                source: &self.text[line.start..end],
                range: range.start.saturating_sub(line.start)..range.end.min(end) - line.start,
                copy: line.copy.as_deref(),
            }
        })
    }

    /// [`Self::selected_lines`] to keep after this layout is gone.
    pub(super) fn kept_lines(&self, range: Range<usize>) -> Vec<KeptLine> {
        let first = self.line_at(range.start);
        self.selected_lines(range)
            .zip(&self.lines[first..])
            .map(|(line, source)| KeptLine {
                newlines: line.newlines,
                source: line.source.to_owned(),
                range: line.range,
                copy: source.copy.clone(),
            })
            .collect()
    }

    /// Where the grapheme at `offset` ends, a hard break being one; the end of the text there.
    pub(crate) fn next_grapheme(&self, offset: usize) -> usize {
        offset
            + self.text[offset..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    /// Where the grapheme before `offset` starts, a hard break being one; the start of the text
    /// there.
    pub(crate) fn previous_grapheme(&self, offset: usize) -> usize {
        offset
            - self.text[..offset]
                .graphemes(true)
                .next_back()
                .map_or(0, str::len)
    }

    /// The source a row shows, which what a soft wrap dropped is not part of.
    pub(super) fn source(&self, row: usize) -> Range<usize> {
        self.sources
            .get(row)
            .map_or(0..0, |source| source.range.clone())
    }

    /// The cells of a row's graphemes that are in a range of offsets.
    pub(crate) fn cells(&self, row: usize, range: &Range<usize>) -> Range<u16> {
        let Some(source) = self.sources.get(row) else {
            return 0..0;
        };
        let mut cells: Option<Range<usize>> = None;
        let mut right = source.column;
        for (at, grapheme) in self.text[source.range.clone()].grapheme_indices(true) {
            let start = source.range.start + at;
            let left = right;
            right += width(grapheme);
            if start < range.end && start + grapheme.len() > range.start {
                cells.get_or_insert(left..right).end = right;
            }
        }
        let cell = |column| u16::try_from(column).unwrap_or(u16::MAX);
        cells.map_or(0..0, |cells| cell(cells.start)..cell(cells.end))
    }

    /// Whether a view of `width` cells cuts a row off.
    pub(super) fn overflows(&self, width: u16) -> bool {
        self.widest > usize::from(width)
    }

    /// Whether the grapheme at `offset` is past the right edge of a view of `width` cells, or
    /// across it, and so not drawn.
    pub(super) fn cut(&self, offset: usize, width: u16) -> bool {
        if !self.overflows(width) {
            return false;
        }
        let row = self
            .sources
            .partition_point(|source| source.range.start <= offset)
            .saturating_sub(1);
        // The first grapheme that does not end inside the view, or the end of a row that fits.
        let edge = self.offset_at(row, width);
        offset >= edge && edge < self.source(row).end
    }

    /// The start of the grapheme drawn at a cell. A cell in the gutter gives the row's start, one
    /// past the row's text its end, and a row past the last the end of the text.
    pub(crate) fn offset_at(&self, row: usize, column: u16) -> usize {
        let Some(source) = self.sources.get(row) else {
            return self.text.len();
        };
        let mut right = source.column;
        for (at, grapheme) in self.text[source.range.clone()].grapheme_indices(true) {
            right += width(grapheme);
            if usize::from(column) < right {
                return source.range.start + at;
            }
        }
        source.range.end
    }

    /// The row and column of an offset. A space a soft wrap dropped, and what a row shows after
    /// it, which has no width, sit at the end of the row it was dropped from.
    pub(crate) fn position_of(&self, offset: usize) -> (usize, u16) {
        let row = self
            .sources
            .partition_point(|source| source.range.start <= offset)
            .saturating_sub(1);
        let Some(source) = self.sources.get(row) else {
            return (0, 0);
        };
        let before: usize = self.text[source.range.clone()]
            .grapheme_indices(true)
            .take_while(|(at, grapheme)| source.range.start + at + grapheme.len() <= offset)
            .map(|(_, grapheme)| width(grapheme))
            .sum();
        let column = u16::try_from(source.column + before).unwrap_or(u16::MAX);
        (row, column)
    }

    /// The width the lines are wrapped to.
    pub(super) fn width(&self) -> u16 {
        self.width
    }

    /// The source of the drawn line holding `offset`, without the hard break that ends it.
    pub(crate) fn drawn_line(&self, offset: usize) -> Range<usize> {
        let line = self.line_at(offset);
        let start = self.lines.get(line).map_or(0, |line| line.start);
        start..self.end_of(line)
    }

    /// An offset as its line's number and the characters from where that number starts, which
    /// keep naming the same text when an earlier line changes length or the width changes.
    pub(crate) fn line_of(&self, offset: usize) -> (usize, usize) {
        let Some(line) = self.lines.get(self.line_at(offset)) else {
            return (0, 0);
        };
        let start = self.lines[self.first_of(line.number)].start;
        let character = self.text[start..]
            .char_indices()
            .take_while(|(at, _)| start + at < offset)
            .count();
        (line.number, character)
    }

    /// The offset of a character of the lines numbered `number`. One past them gives their end.
    /// With no such line it is the start of the first one after, or the end of the text.
    pub(crate) fn offset_of(&self, number: usize, character: usize) -> usize {
        let first = self.first_of(number);
        let Some(line) = self.lines.get(first) else {
            return self.text.len();
        };
        if line.number != number {
            return line.start;
        }
        let last = self.lines.partition_point(|line| line.number <= number) - 1;
        let end = self.end_of(last);
        self.text[line.start..end]
            .char_indices()
            .nth(character)
            .map_or(end, |(at, _)| line.start + at)
    }

    /// Whether the lines numbered `number` are a table row's, which another width draws anew.
    pub(super) fn in_table(&self, number: usize) -> bool {
        // A grid's header number has no line in records, whose first line then stands for it.
        self.lines
            .get(self.first_of(number))
            .is_some_and(|line| matches!(line.copy.as_deref(), Some(CopyLine::Table(_))))
    }

    /// The number of the line holding `offset`.
    pub(super) fn number_at(&self, offset: usize) -> usize {
        self.lines
            .get(self.line_at(offset))
            .map_or(0, |line| line.number)
    }

    fn line_at(&self, offset: usize) -> usize {
        self.lines
            .partition_point(|line| line.start <= offset)
            .saturating_sub(1)
    }

    fn first_of(&self, number: usize) -> usize {
        self.lines.partition_point(|line| line.number < number)
    }

    fn end_of(&self, line: usize) -> usize {
        self.lines
            .get(line + 1)
            .map_or(self.text.len(), |next| next.start - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::{Content, Fill, Wrap};
    use ratatui::style::{Color, Style};
    use ratatui::text::Span;

    fn line(gutter: &'static str, shows_gutter: bool, text: &str, wrap: Wrap) -> LogicalLine {
        let content = Content::Text {
            gutter,
            shows_gutter,
            text: text.to_string(),
            style: Style::default(),
            wrap,
        };
        LogicalLine::new(content, Fill::After(Style::default()))
    }

    fn spans(prefix: &'static str, text: &[&'static str]) -> LogicalLine {
        let content = Content::Spans {
            prefix: vec![Span::raw(prefix)],
            text: text.iter().copied().map(Span::raw).collect(),
        };
        LogicalLine::new(content, Fill::After(Style::default()))
    }

    fn drawn(layout: &TextLayout) -> Vec<String> {
        layout
            .rows()
            .iter()
            .map(|row| row.to_string().trim_end().to_string())
            .collect()
    }

    #[test]
    fn wide_characters_and_combining_marks_map_to_offsets() {
        // e + U+0301 is one cell and three bytes; 日 and 本 are two cells and three bytes each.
        let text = "e\u{301}日本x";
        let layout = TextLayout::new(vec![line("> ", true, text, Wrap::Character)], 40);

        // Columns 0 and 1 are the gutter; each cell of a wide character names its start.
        let offsets: Vec<usize> = (0..10).map(|column| layout.offset_at(0, column)).collect();
        assert_eq!(offsets, [0, 0, 0, 3, 3, 6, 6, 9, 10, 10]);
        for (offset, column) in [(0, 2), (3, 3), (6, 5), (9, 7), (10, 8)] {
            assert_eq!(layout.position_of(offset), (0, column), "offset {offset}");
        }
        // An offset inside a character names that character's cell.
        assert_eq!(layout.position_of(4), (0, 3));
        assert_eq!(layout.offset_at(9, 0), text.len());
    }

    #[test]
    fn a_sound_mark_takes_the_cell_it_is_drawn_in() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::Widget;

        let text = "\u{ff76}\u{ff9e}x";
        let layout = TextLayout::new(vec![line("> ", true, text, Wrap::Character)], 40);
        let area = Rect::new(0, 0, 10, 1);
        let mut buffer = Buffer::empty(area);
        ratatui::widgets::Paragraph::new(layout.rows()[0].as_ref().clone())
            .render(area, &mut buffer);
        assert_eq!(buffer[(4, 0)].symbol(), "x");

        let x = text.find('x').unwrap();
        assert_eq!(layout.cells(0, &(x..text.len())), 4..5);
        assert_eq!(layout.offset_at(0, 4), x);
        assert_eq!(layout.offset_at(0, 3), 0);
        assert_eq!(layout.position_of(x), (0, 4));
        assert!(layout.cut(x, 4));
        assert!(layout.overflows(4));
    }

    #[test]
    fn word_and_character_wraps() {
        // Six cells less the gutter and the right margin leave three, then five at width 8.
        let layout = TextLayout::new(
            vec![
                line("> ", true, "ab     cdefg", Wrap::Word),
                line("> ", false, "ab cd ef", Wrap::Character),
            ],
            8,
        );

        assert_eq!(drawn(&layout), ["> ab", "  cdefg", "  ab cd", "   ef"],);
        // The second word row starts after the spaces the wrap dropped.
        assert_eq!(layout.offset_at(1, 2), 7);
        assert_eq!(layout.position_of(7), (1, 2));
        // A dropped space belongs to the end of the row before.
        assert_eq!(layout.position_of(6), (0, 7));
        // A character wrap drops nothing, so its rows meet.
        assert_eq!(layout.offset_at(2, 7), 18);
        assert_eq!(layout.offset_at(3, 2), 18);
        assert_eq!(layout.position_of(18), (3, 2));
    }

    #[test]
    fn a_word_with_no_width_after_a_full_row_lays_out() {
        // Two cells of room: "ab" fills the row, the space is dropped, U+200B joins the row.
        let text = "ab \u{200b} cd";
        let layout = TextLayout::new(vec![line("> ", true, text, Wrap::Word)], 5);

        assert_eq!(drawn(&layout), ["> ab\u{200b}", "  cd"]);
        assert_eq!(layout.offset_at(1, 0), text.find("cd").unwrap());
        // The row's source ends at the dropped space; what follows has no width.
        assert_eq!(layout.offset_at(0, u16::MAX), 2);
        assert_eq!(layout.position_of(3), (0, 4));

        for width in 0..=40 {
            let logical = || line("> ", true, text, Wrap::Word);
            let layout = TextLayout::new(vec![logical()], width);
            let expected: Vec<_> = logical().rows(width).into_iter().map(Arc::new).collect();
            assert_eq!(layout.rows(), expected, "width {width}");
            // What an anchor relies on.
            for row in 0..layout.rows().len() {
                let start = layout.offset_at(row, 0);
                assert_eq!(layout.position_of(start).0, row, "width {width}");
            }
        }
    }

    #[test]
    fn a_layout_at_another_width_keeps_source_offsets() {
        let text = "alpha beta gamma delta";
        let at = |width| TextLayout::new(vec![line("> ", true, text, Wrap::Word)], width);
        let narrow = at(9);
        let offset = text.find("gamma").unwrap();
        assert_eq!(narrow.position_of(offset), (2, 2));

        let wide = at(80);

        for layout in [&wide, &narrow] {
            assert_eq!(layout.offset_at(layout.rows().len(), 0), text.len());
        }
        assert_eq!(wide.position_of(offset), (0, 2 + offset as u16));
        assert_eq!(wide.offset_at(0, 2 + offset as u16), offset);
    }

    #[test]
    fn range_text_joins_soft_wraps_keeps_hard_breaks_and_leaves_out_gutter_and_padding() {
        let layout = TextLayout::new(
            vec![
                spans("⏺ ", &["Read", "(a.rs)"]),
                line("  - ", true, "one two   three", Wrap::Word),
                spans("", &[]),
                line("  - ", false, "    indented_code();", Wrap::Character),
            ],
            12,
        );

        let all = "Read(a.rs)\none two   three\n\n    indented_code();";
        // Each row's text, after what lies between it and the row before.
        let mut end = 0;
        assert_eq!(
            layout.text(0..layout.offset_at(layout.rows().len(), 0)),
            all
        );
        let rows: Vec<(&str, &str)> = (0..layout.rows().len())
            .map(|row| {
                let from = layout.offset_at(row, 0);
                let gap = layout.text(end..from);
                end = layout.offset_at(row, u16::MAX);
                (gap, layout.text(from..end))
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("", "Read(a.rs)"),
                ("\n", "one two"),
                ("   ", "three"),
                ("\n", ""),
                ("\n", "    ind"),
                ("", "ented_c"),
                ("", "ode();"),
            ]
        );
        assert_eq!(layout.offset_at(layout.rows().len(), 0), all.len());
    }

    #[test]
    fn the_cells_of_a_range_cover_its_graphemes_on_a_row() {
        // The gutter is two cells; 日 and 本 are two each, and the accent none of its own.
        let layout = TextLayout::new(vec![line("> ", true, "e\u{301}日本x", Wrap::Character)], 40);

        assert_eq!(layout.cells(0, &(0..11)), 2..8);
        assert_eq!(layout.cells(0, &(3..9)), 3..7);
        // A range that starts inside a grapheme takes all of it.
        assert_eq!(layout.cells(0, &(1..3)), 2..3);
        assert!(layout.cells(0, &(3..3)).is_empty());
        assert!(layout.cells(1, &(0..11)).is_empty());
    }

    #[test]
    fn what_a_view_cuts_off_a_row_starts_past_its_right_edge() {
        // The prefix is two cells and 日 is in cells 3 and 4.
        let layout = TextLayout::new(
            vec![
                spans("> ", &["a日bcdefghi"]),
                line("> ", true, "one two   three", Wrap::Word),
            ],
            12,
        );

        for (width, cut) in [(6, vec![]), (5, vec![4]), (4, vec![1, 4]), (3, vec![1, 4])] {
            let found: Vec<usize> = [0, 1, 4]
                .into_iter()
                .filter(|offset| layout.cut(*offset, width))
                .collect();
            assert_eq!(found, cut, "width {width}");
        }
        // The third space, which the soft wrap dropped, is on a row that fits, whatever other rows
        // do.
        assert_eq!(layout.rows().len(), 3);
        assert!(!layout.cut(22, 12));
        assert!(layout.overflows(12));
        assert!(!layout.overflows(13));
    }

    #[test]
    fn its_rows_are_the_rows_logical_lines_draw() {
        let lines = || {
            let mut filled = line("> ", true, "user text 日本語 e\u{301}", Wrap::Character);
            filled.fill = Fill::Row(Style::default().bg(Color::Blue));
            vec![
                filled,
                line("⏺ ", true, "  leading and    inner   spaces   ", Wrap::Word),
                line("⏺ ", false, "", Wrap::Word),
                line("", false, "a-word-much-wider-than-any-row", Wrap::Word),
                line("    ", false, "👨‍👩‍👧 family 👨‍👩‍👧👨‍👩‍👧", Wrap::Character),
                spans("⏺ ", &["Shell", "(ls)"]),
                spans("", &[]),
            ]
        };

        let all = lines()
            .iter()
            .map(|line| line.source().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        for width in 0..=40 {
            let layout = TextLayout::new(lines(), width);
            let expected: Vec<_> = lines()
                .iter()
                .flat_map(|line| line.rows(width))
                .map(Arc::new)
                .collect();
            assert_eq!(layout.rows(), expected, "width {width}");

            // Every position the layout reports maps back to itself or earlier in the text.
            for (offset, _) in all.grapheme_indices(true) {
                let (row, column) = layout.position_of(offset);
                assert!(row < layout.rows().len(), "width {width}, offset {offset}");
                assert!(layout.offset_at(row, column) <= offset);
            }
        }
    }

    #[test]
    fn a_character_of_a_line_is_an_offset_and_back() {
        let layout = TextLayout::new(
            vec![
                line("> ", true, "ab", Wrap::Word),
                line("> ", false, "", Wrap::Word),
                line("> ", false, "c日", Wrap::Word),
            ],
            40,
        );
        let text = "ab\n\nc日";
        assert_eq!(layout.offset_at(layout.rows().len(), 0), text.len());

        for offset in [0, 2, 3, 4, 5, text.len()] {
            let (line, character) = layout.line_of(offset);
            assert_eq!(layout.offset_of(line, character), offset, "offset {offset}");
        }
        // Past its line and past the last line.
        assert_eq!(layout.offset_of(0, 3), 2);
        assert_eq!(layout.offset_of(3, 0), text.len());
    }

    #[test]
    fn each_drawn_line_of_a_table_row_is_an_offset_and_back() {
        let row = |text, number| spans("> ", text).with_number(number);
        let lines = || {
            vec![
                spans("> ", &["above"]).with_number(0),
                row(&["ab"], 2),
                row(&[""], 2),
                row(&["c日"], 2),
                spans("> ", &["below"]).with_number(3),
            ]
        };
        let layout = TextLayout::new(lines(), 40);

        for (offset, _) in "above\nab\n\nc日\nbelow".char_indices() {
            let (number, character) = layout.line_of(offset);
            assert_eq!(
                layout.offset_of(number, character),
                offset,
                "offset {offset}"
            );
        }
        assert_eq!(layout.drawn_line(11), 10..14);
        // A number with no line, the header's here, is the first line after it.
        assert_eq!(layout.offset_of(1, 4), 6);
        assert_eq!(layout.offset_of(9, 0), layout.drawn_line(usize::MAX).end);

        // Another width keeps a place outside the table.
        let other = TextLayout::new(lines(), 41);
        let (number, character) = layout.line_of(17);
        assert_eq!(other.offset_of(number, character), 17);
    }

    /// e + U+0301, 日, a hard break, a zero-width space, x.
    const GRAPHEMES: &str = "e\u{301}日\n\u{200b}x";

    fn graphemes() -> TextLayout {
        TextLayout::new(
            vec![
                line("> ", true, "e\u{301}日", Wrap::Character),
                line("> ", false, "\u{200b}x", Wrap::Character),
            ],
            40,
        )
    }

    #[test]
    fn the_next_grapheme_ends_the_one_at_an_offset() {
        let layout = graphemes();

        let mut offsets = vec![0];
        while *offsets.last().unwrap() < GRAPHEMES.len() {
            offsets.push(layout.next_grapheme(*offsets.last().unwrap()));
        }

        // The accent goes with its letter, and the character with no width stands alone.
        assert_eq!(offsets, [0, 3, 6, 7, 10, 11]);
        assert_eq!(layout.next_grapheme(GRAPHEMES.len()), GRAPHEMES.len());
    }

    #[test]
    fn the_previous_grapheme_starts_the_one_before_an_offset() {
        let layout = graphemes();

        let mut offsets = vec![GRAPHEMES.len()];
        while *offsets.last().unwrap() > 0 {
            offsets.push(layout.previous_grapheme(*offsets.last().unwrap()));
        }

        assert_eq!(offsets, [11, 10, 7, 6, 3, 0]);
        assert_eq!(layout.previous_grapheme(0), 0);
    }

    #[test]
    fn nothing_laid_out_has_one_position() {
        let layout = TextLayout::new(Vec::new(), 10);

        assert!(layout.rows().is_empty());
        assert_eq!(layout.offset_at(0, 3), 0);
        assert_eq!(layout.position_of(0), (0, 0));
    }
}
