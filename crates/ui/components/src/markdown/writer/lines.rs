//! Lines behind the prefixes of the blocks they are in.
//!
//! Derived from the `Writer` of OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it builds logical lines, which
//! are wrapped later, with list markers in their source and indents and quote bars in prefixes.

use super::Writer;
use crate::projection::{ANSWER_GUTTER, Content, Fill, LogicalLine, Wrap};
use ratatui::style::Style;
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

/// A block that every line inside it is drawn in.
pub(super) enum Container {
    Quote,
    Item {
        /// Cells in front of the marker.
        pad: usize,
        marker_width: usize,
        /// Until the item's first line takes it.
        marker: Option<Span<'static>>,
        /// How many lines there were before the item.
        start: usize,
    },
    IndentedCode,
}

/// The line being written.
pub(super) struct OpenLine {
    first: Vec<Span<'static>>,
    rest: Vec<Span<'static>>,
    pub(super) text: Vec<Span<'static>>,
    wrap: Wrap,
}

impl Writer<'_> {
    /// The open line, started if there is none.
    pub(super) fn open_line(&mut self, wrap: Wrap) -> &mut OpenLine {
        let line = match self.open.take() {
            Some(line) => line,
            None => self.new_line(wrap, true),
        };
        self.open.insert(line)
    }

    /// An empty line behind the containers' prefixes, with the marker that is due if `marked`.
    fn new_line(&mut self, wrap: Wrap, marked: bool) -> OpenLine {
        let body = self.theme.item_card_body;
        let quote = body.patch(self.theme.markdown.quote);
        let indent = " ".repeat(ANSWER_GUTTER.width());
        let gutter = if self.lines.is_empty() {
            ANSWER_GUTTER.to_string()
        } else {
            indent.clone()
        };
        let mut line = OpenLine {
            first: vec![Span::styled(gutter, body)],
            rest: vec![Span::styled(indent, body)],
            text: Vec::new(),
            wrap,
        };
        // Of the items, only the innermost indents.
        let innermost = self
            .containers
            .iter()
            .rposition(|container| matches!(container, Container::Item { .. }));
        for (index, container) in self.containers.iter_mut().enumerate() {
            let prefix = match container {
                Container::Quote => Span::styled("> ", quote),
                Container::IndentedCode => Span::styled("    ", body),
                Container::Item {
                    pad,
                    marker_width,
                    marker,
                    ..
                } if Some(index) == innermost => {
                    let indent = Span::styled(" ".repeat(*pad + *marker_width), body);
                    if let Some(marker) = marker.take_if(|_| marked) {
                        line.first.push(Span::styled(" ".repeat(*pad), body));
                        line.rest.push(indent);
                        line.text.push(marker);
                        continue;
                    }
                    indent
                }
                Container::Item { .. } => continue,
            };
            // What follows a marker is drawn after it, so it is part of the text.
            if line.text.is_empty() {
                line.first.push(prefix.clone());
            } else {
                line.text.push(prefix.clone());
            }
            line.rest.push(prefix);
        }
        line
    }

    /// The cells a line has for its text, behind the containers' prefixes.
    pub(super) fn room(&mut self) -> usize {
        let prefix: usize = self
            .new_line(Wrap::Word, false)
            .rest
            .iter()
            .map(|span| span.content.width())
            .sum();
        match self.width {
            0 => usize::MAX,
            width => usize::from(width).saturating_sub(prefix),
        }
    }

    pub(super) fn take_number(&mut self) -> usize {
        self.next_number += 1;
        self.next_number - 1
    }

    /// Adds a line of a table row that is already laid out for the width, so it is never wrapped.
    pub(super) fn push_unwrapped(&mut self, spans: Vec<Span<'static>>, row: usize) {
        let mut line = self.new_line(Wrap::Word, true);
        line.text.extend(spans);
        let content = Content::Spans {
            prefix: line.first,
            text: line.text,
        };
        let line = LogicalLine::new(content, Fill::None);
        self.lines.push(line.of_table_row(row));
        self.ends_blank = false;
    }

    pub(super) fn flush(&mut self) {
        if let Some(content) = self.close_line() {
            self.push(content);
        }
    }

    /// [`Self::flush`], for a wrapping line of a table row.
    pub(super) fn flush_table_row(&mut self, row: usize) {
        if let Some(content) = self.close_line() {
            let line = LogicalLine::new(content, Fill::After(Style::default()));
            self.lines.push(line.of_table_row(row));
        }
    }

    fn close_line(&mut self) -> Option<Content> {
        let OpenLine {
            first,
            rest,
            text,
            wrap,
        } = self.open.take()?;
        self.ends_blank = false;
        Some(Content::Styled {
            first,
            rest,
            text,
            wrap,
        })
    }

    /// A blank line between blocks: never the first, and never two together.
    pub(super) fn blank(&mut self) {
        if self.lines.is_empty() || self.ends_blank {
            return;
        }
        let quoted = self
            .containers
            .iter()
            .any(|container| matches!(container, Container::Quote));
        let content = if quoted {
            // The marker stays for the line it belongs to.
            let OpenLine {
                first,
                rest,
                text,
                wrap,
            } = self.new_line(Wrap::Word, false);
            Content::Styled {
                first,
                rest,
                text,
                wrap,
            }
        } else {
            Content::Spans {
                prefix: Vec::new(),
                text: Vec::new(),
            }
        };
        self.push(content);
        self.ends_blank = true;
    }

    fn push(&mut self, content: Content) {
        let number = self.take_number();
        let line = LogicalLine::new(content, Fill::After(Style::default()));
        self.lines.push(line.with_number(number));
    }
}
