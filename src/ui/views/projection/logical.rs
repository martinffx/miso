//! A line of the projection before it is wrapped, with its source text apart from the gutter in
//! front of it and the padding behind, so that neither has to be picked back out of drawn rows.

use super::block::RenderedLine;
use super::render::{content_width, display_width, wrap_logical_line};
use crate::ui::views::text::wrap_words;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

pub(crate) struct LogicalLine {
    pub(crate) content: Content,
    pub(crate) fill: Fill,
}

pub(crate) enum Content {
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
    /// One row of several styles, never wrapped: what does not fit was already cut, or is left
    /// for the terminal to clip.
    Spans {
        prefix: Vec<Span<'static>>,
        text: Vec<Span<'static>>,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Wrap {
    Word,
    Character,
    Never,
}

/// What pads a row out to the width.
#[derive(Clone, Copy)]
pub(crate) enum Fill {
    None,
    /// A span of its own after the text.
    After(Style),
    /// The row takes this style, and the padding joins the last span.
    Row(Style),
}

impl LogicalLine {
    /// The rows that draw this line in `width` columns; a width of 0 neither wraps nor pads.
    pub(crate) fn rows(self, width: u16) -> Vec<RenderedLine> {
        let fill = self.fill;
        match self.content {
            Content::Text {
                gutter,
                shows_gutter,
                text,
                style,
                wrap,
            } => {
                let gutter_width = display_width(gutter);
                let room = content_width(usize::from(width), gutter_width);
                let indent = " ".repeat(gutter_width);
                let chunks = match wrap {
                    Wrap::Word => wrap_words(&text, room),
                    Wrap::Character => wrap_logical_line(&text, room),
                    Wrap::Never => vec![text],
                };
                chunks
                    .into_iter()
                    .enumerate()
                    .map(|(index, chunk)| {
                        let prefix = if index == 0 && shows_gutter {
                            gutter
                        } else {
                            &indent
                        };
                        let span = Span::styled(format!("{prefix}{chunk}"), style);
                        filled(Line::from(span), width, fill)
                    })
                    .collect()
            }
            Content::Spans { mut prefix, text } => {
                prefix.extend(text);
                vec![filled(Line::from(prefix), width, fill)]
            }
        }
    }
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
