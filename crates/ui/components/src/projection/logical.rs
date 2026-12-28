//! A line of the projection before it is wrapped, with its source text apart from the gutter in
//! front of it and the padding behind, so that neither has to be picked back out of drawn rows.

use super::block::RenderedLine;
use super::render::{content_width, display_width, wrap_logical_line};
use crate::markdown::copy::CopyLine;
use crate::text::wrap_words;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::borrow::Cow;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

pub struct LogicalLine {
    pub(crate) content: Content,
    pub(crate) fill: Fill,
    /// The number that finds a line again at another width, taken from the source for a block
    /// that draws other lines at other widths; the drawn lines of one table row share theirs.
    /// `None` for its place among the lines of its block, which are the same at every width.
    number: Option<usize>,
    /// Boxed, as most lines of a transcript have none.
    pub(crate) copy: Option<Box<CopyLine>>,
}

pub enum Content {
    /// Source text in one style, which its gutter shares.
    Text {
        /// What the first row carries; every other row is indented by as many blank cells.
        gutter: &'static str,
        /// False for a line that continues its block.
        shows_gutter: bool,
        text: String,
        style: Style,
        wrap: Wrap,
    },
    /// Source text in several styles, wrapped, behind a prefix that may change width after the
    /// first row.
    Styled {
        /// What the first row carries.
        first: Vec<Span<'static>>,
        /// What every other row carries.
        rest: Vec<Span<'static>>,
        text: Vec<Span<'static>>,
        wrap: Wrap,
    },
    /// One row, never wrapped: what does not fit was already cut, or is left for the terminal to
    /// clip.
    Spans {
        prefix: Vec<Span<'static>>,
        text: Vec<Span<'static>>,
    },
}

#[derive(Clone, Copy)]
pub enum Wrap {
    Word,
    Character,
}

/// What pads a row out to the width.
#[derive(Clone, Copy)]
pub enum Fill {
    None,
    /// A span of its own after the text.
    After(Style),
    /// The row takes this style, and the padding joins the last span.
    Row(Style),
}

/// A drawn row, with what it shows of its line's source.
pub(crate) struct Row {
    pub(crate) line: RenderedLine,
    /// The cells in front of the source: the gutter, its indent or the prefix.
    pub(crate) gutter_width: usize,
    /// The bytes of [`LogicalLine::source`] this row shows. It ends at the first space dropped
    /// inside the row; what follows has no width.
    pub(crate) source: Range<usize>,
}

impl LogicalLine {
    pub(crate) fn new(content: Content, fill: Fill) -> Self {
        Self {
            content,
            fill,
            number: None,
            copy: None,
        }
    }

    /// Numbers it from its source.
    pub(crate) fn with_number(mut self, number: usize) -> Self {
        self.number = Some(number);
        self
    }

    /// Its number, being the `place`th line of its block.
    pub(crate) fn number(&self, place: usize) -> usize {
        self.number.unwrap_or(place)
    }

    /// The text this line draws, without its gutter or padding.
    pub(crate) fn source(&self) -> Cow<'_, str> {
        match &self.content {
            Content::Text { text, .. } => Cow::Borrowed(text),
            Content::Styled { text, .. } | Content::Spans { text, .. } => Cow::Owned(joined(text)),
        }
    }

    /// The rows that draw this line in `width` columns; a width of 0 neither wraps nor pads.
    pub(crate) fn rows(&self, width: u16) -> Vec<RenderedLine> {
        self.mapped_rows(width)
            .into_iter()
            .map(|row| row.line)
            .collect()
    }

    /// [`Self::rows`], each with the part of [`Self::source`] it shows.
    pub(crate) fn mapped_rows(&self, width: u16) -> Vec<Row> {
        let fill = self.fill;
        match &self.content {
            Content::Text {
                gutter,
                shows_gutter,
                text,
                style,
                wrap,
            } => {
                let indent = Span::styled(" ".repeat(display_width(gutter)), *style);
                let first = if *shows_gutter {
                    Span::styled(*gutter, *style)
                } else {
                    indent.clone()
                };
                let text = Span::styled(text.as_str(), *style);
                wrapped_rows(&[first], &[indent], &[text], *wrap, width, fill)
            }
            Content::Styled {
                first,
                rest,
                text,
                wrap,
            } => wrapped_rows(first, rest, text, *wrap, width, fill),
            Content::Spans { prefix, text } => {
                let spans: Vec<_> = prefix.iter().chain(text).cloned().collect();
                vec![Row {
                    line: filled(Line::from(spans), width, fill),
                    gutter_width: prefix_width(prefix),
                    source: 0..text.iter().map(|span| span.content.len()).sum(),
                }]
            }
        }
    }
}

/// `text` wrapped behind `first` on its first row and `rest` on the others.
fn wrapped_rows(
    first: &[Span<'_>],
    rest: &[Span<'_>],
    text: &[Span<'_>],
    wrap: Wrap,
    width: u16,
    fill: Fill,
) -> Vec<Row> {
    let (first_width, rest_width) = (prefix_width(first), prefix_width(rest));
    let room = |prefix_width| content_width(usize::from(width), prefix_width);
    // Most lines fit, and need no wrap.
    if prefix_width(text) <= room(first_width) {
        return vec![Row {
            line: filled(row_line(first, text, text), width, fill),
            gutter_width: first_width,
            source: 0..text.iter().map(|span| span.content.len()).sum(),
        }];
    }

    let source = joined(text);
    let wrapped = |part: &str, prefix_width: usize| match wrap {
        Wrap::Word => wrap_words(part, room(prefix_width)),
        Wrap::Character => wrap_logical_line(part, room(prefix_width)),
    };
    let mut chunks = wrapped(&source, first_width);
    // The wraps are greedy, so what follows the first row wraps again on its own, at its own room.
    if first_width != rest_width
        && let Some(at) = chunks.get(1).map(|next| next.source.start)
    {
        chunks.truncate(1);
        chunks.extend(
            wrapped(&source[at..], rest_width)
                .into_iter()
                .map(|mut chunk| {
                    chunk.source = at + chunk.source.start..at + chunk.source.end;
                    chunk
                }),
        );
    }

    // A wrap drops only spaces, and only after those it keeps, so each character of a row is the
    // next equal one of the source.
    let mut styled = text
        .iter()
        .flat_map(|span| span.content.chars().map(|ch| (ch, span.style)));
    chunks
        .into_iter()
        .enumerate()
        .map(|(index, chunk)| {
            let (prefix, gutter_width) = if index == 0 {
                (first, first_width)
            } else {
                (rest, rest_width)
            };
            let mut shown = Vec::new();
            for ch in chunk.text.chars() {
                if let Some((_, style)) = styled.by_ref().find(|(of, _)| *of == ch) {
                    push_merged(&mut shown, ch.encode_utf8(&mut [0; 4]), style);
                }
            }
            Row {
                line: filled(row_line(prefix, &shown, text), width, fill),
                gutter_width,
                source: chunk.source,
            }
        })
        .collect()
}

/// `shown`, a part of `text`, behind `prefix`.
fn row_line(prefix: &[Span<'_>], shown: &[Span<'_>], text: &[Span<'_>]) -> RenderedLine {
    let mut spans = Vec::with_capacity(prefix.len() + shown.len() + 1);
    let written = |span: &&Span<'_>| !span.content.is_empty();
    for span in prefix.iter().chain(shown).filter(written) {
        push_merged(&mut spans, &span.content, span.style);
    }
    // A row keeps a span, for its fill to join.
    if spans.is_empty() {
        let style = text.first().map_or_else(Style::default, |span| span.style);
        spans.push(Span::styled(String::new(), style));
    }
    Line::from(spans)
}

/// Adds `text` to the last span when that has the same style, so a grapheme is not split.
/// Otherwise the last span still takes the marks that lead `text`: ratatui draws nothing of no
/// width that starts a span.
// shortcut: a table cell or label that itself starts with a mark still loses it, move the mark
// onto the padding before it when an answer needs that.
pub(crate) fn push_merged(spans: &mut Vec<Span<'static>>, mut text: &str, style: Style) {
    if let Some(last) = spans.last_mut() {
        let end = if last.style == style {
            text.len()
        } else {
            text.find(|ch| !is_mark(ch)).unwrap_or(text.len())
        };
        let (joining, rest) = text.split_at(end);
        if !joining.is_empty() {
            last.content.to_mut().push_str(joining);
        }
        text = rest;
        if text.is_empty() {
            return;
        }
    }
    spans.push(Span::styled(text.to_string(), style));
}

/// Whether `ch` takes no cell and belongs to the grapheme before it, unlike a zero-width space.
fn is_mark(ch: char) -> bool {
    ch.width() == Some(0) && format!("a{ch}").graphemes(true).count() == 1
}

fn prefix_width(prefix: &[Span<'_>]) -> usize {
    prefix.iter().map(|span| display_width(&span.content)).sum()
}

pub(crate) fn joined(spans: &[Span<'_>]) -> String {
    spans.iter().map(|span| span.content.as_ref()).collect()
}

fn filled(mut line: RenderedLine, width: u16, fill: Fill) -> RenderedLine {
    let used: usize = line
        .spans
        .iter()
        .map(|span| display_width(&span.content))
        .sum();
    let padding = " ".repeat(usize::from(width).saturating_sub(used));
    match fill {
        Fill::None => {}
        Fill::After(style) => {
            if !padding.is_empty() {
                line.spans.push(Span::styled(padding, style));
            }
        }
        Fill::Row(style) => {
            if let Some(last) = line.spans.last_mut() {
                last.content.to_mut().push_str(&padding);
            }
            line.style = style;
        }
    }
    line
}

#[cfg(test)]
mod tests;
