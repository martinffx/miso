//! Lines behind the prefixes of the blocks they are in.
//!
//! Derived from the `Writer` of OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it builds logical lines, which
//! are wrapped later, with list markers in their source and indents and quote bars in prefixes.

use super::{Link, Writer};
use crate::markdown::copy::{CopyLine, Fragment, LineCopy, Marks, Runs, TableLine, push_run};
use crate::markdown::html::web_destination;
use crate::markdown::table::DrawnLine;
use crate::projection::{ANSWER_GUTTER, Content, Fill, LogicalLine, Wrap};
use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::Span;
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

/// A block that every line inside it is drawn in.
pub(super) enum Container {
    Quote,
    Item {
        /// Cells in front of the marker.
        pad: usize,
        /// The marker as it is copied, as wide as the drawn one.
        copy_marker: String,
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
    pub(super) copy: LineCopy,
    /// How many spans of `text` are counted, and their bytes.
    counted: (usize, usize),
}

impl OpenLine {
    /// The bytes of `text`.
    fn len(&mut self) -> usize {
        let (spans, bytes) = self.counted;
        let added = self.text[spans..].iter().map(|span| span.content.len());
        self.counted = (self.text.len(), bytes + added.sum::<usize>());
        self.counted.1
    }

    /// Adds a span with its inline styles.
    pub(super) fn push_marked(&mut self, span: Span<'static>, marks: &Marks) {
        let start = self.len();
        let range = start..start + span.content.len();
        push_run(&mut self.copy.runs, range, marks);
        self.text.push(span);
    }

    /// Adds spans whose inline styles are `runs`, by their own bytes.
    pub(super) fn extend_marked(&mut self, spans: Vec<Span<'static>>, runs: Runs) {
        let start = self.len();
        for (range, marks) in runs {
            push_run(
                &mut self.copy.runs,
                start + range.start..start + range.end,
                &marks,
            );
        }
        self.text.extend(spans);
    }

    fn into_parts(self) -> (Content, LineCopy) {
        let content = Content::Styled {
            first: self.first,
            rest: self.rest,
            text: self.text,
            wrap: self.wrap,
        };
        (content, self.copy)
    }
}

impl Writer<'_> {
    pub(super) fn style(&self) -> Style {
        // A plain answer's text style.
        let body = self.theme.item_card_body;
        self.styles.last().map_or(body, |(style, _)| *style)
    }

    pub(super) fn marks(&self) -> Marks {
        self.styles
            .last()
            .map_or_else(Marks::default, |(_, marks)| marks.clone())
    }

    pub(super) fn push_style(&mut self, style: Style) {
        self.styles.push((self.style().patch(style), self.marks()));
    }

    /// Changes what the last pushed style copies as.
    pub(super) fn mark(&mut self, change: impl FnOnce(&mut Marks)) {
        if let Some((_, marks)) = self.styles.last_mut() {
            change(marks);
        }
    }

    pub(super) fn end_link(&mut self) {
        let style = self.style();
        self.styles.pop();
        let Some(Link { url, label }) = self.links.pop() else {
            return;
        };
        if url.is_empty() || url == label {
            return;
        }
        let web = web_destination(&url).map(Into::into);
        self.push_style(Style::default());
        if label.is_empty() {
            self.mark(|marks| marks.link = web);
            self.text(&url, style);
        } else {
            self.mark(|marks| marks.destination = web);
            self.text(" (", self.style());
            self.text(&url, style);
            self.text(")", self.style());
        }
        self.styles.pop();
    }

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
        let gutter = if self.place.drawn {
            indent.clone()
        } else {
            ANSWER_GUTTER.to_string()
        };
        let mut line = OpenLine {
            first: vec![Span::styled(gutter, body)],
            rest: vec![Span::styled(indent, body)],
            text: Vec::new(),
            wrap,
            copy: LineCopy::default(),
            counted: (0, 0),
        };
        // Of the items, only the innermost indents.
        let innermost = self
            .containers
            .iter()
            .rposition(|container| matches!(container, Container::Item { .. }));
        for (index, container) in self.containers.iter_mut().enumerate() {
            match container {
                Container::Quote => {
                    line.copy.prefix.push_str("> ");
                    line.copy.continuation.push_str("> ");
                    line.copy.item_prefix.push_str("> ");
                }
                Container::Item {
                    copy_marker,
                    marker,
                    ..
                } => {
                    let indent = " ".repeat(copy_marker.len());
                    let innermost = Some(index) == innermost;
                    let marked = marked && innermost && marker.is_some();
                    let own = if marked { &*copy_marker } else { &indent };
                    line.copy.prefix.push_str(own);
                    line.copy.continuation.push_str(&indent);
                    let item = if innermost { &*copy_marker } else { &indent };
                    line.copy.item_prefix.push_str(item);
                }
                Container::IndentedCode => {}
            }
            let prefix = match container {
                Container::Quote => Span::styled("> ", quote),
                Container::IndentedCode => Span::styled("    ", body),
                Container::Item {
                    pad,
                    copy_marker,
                    marker,
                    ..
                } if Some(index) == innermost => {
                    let indent = Span::styled(" ".repeat(*pad + copy_marker.len()), body);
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
        line.copy.marker = line.text.iter().map(|span| span.content.len()).sum();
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
        self.place.next_number += 1;
        self.place.next_number - 1
    }

    /// Adds a line of a table that is already laid out for the width, so it is never wrapped.
    pub(super) fn push_unwrapped(
        &mut self,
        drawn: DrawnLine,
        alignments: &Arc<[Alignment]>,
        row: usize,
    ) {
        let mut line = self.new_line(Wrap::Word, true);
        line.text.extend(drawn.spans);
        let content = Content::Spans {
            prefix: line.first,
            text: line.text,
        };
        let (line, prefixes) = (LogicalLine::new(content, Fill::None), line.copy);
        self.push_table_line(line, prefixes, alignments, drawn.fragments, row);
    }

    pub(super) fn flush(&mut self) {
        if let Some((content, copy)) = self.close_line() {
            self.push(content, Some(CopyLine::Text(copy)));
        }
    }

    /// [`Self::flush`], for a wrapping line of a table row.
    pub(super) fn flush_table_row(
        &mut self,
        alignments: &Arc<[Alignment]>,
        fragments: Vec<Fragment>,
        row: usize,
    ) {
        if let Some((content, copy)) = self.close_line() {
            let line = LogicalLine::new(content, Fill::After(Style::default()));
            self.push_table_line(line, copy, alignments, fragments, row);
        }
    }

    fn push_table_line(
        &mut self,
        mut line: LogicalLine,
        prefixes: LineCopy,
        alignments: &Arc<[Alignment]>,
        fragments: Vec<Fragment>,
        row: usize,
    ) {
        line.copy = Some(Box::new(CopyLine::Table(TableLine {
            prefixes,
            alignments: Arc::clone(alignments),
            fragments,
        })));
        self.push_line(line.with_number(row));
        self.ends_blank = false;
    }

    fn close_line(&mut self) -> Option<(Content, LineCopy)> {
        let line = self.open.take()?;
        self.ends_blank = false;
        Some(line.into_parts())
    }

    /// A blank line between blocks: never the first, and never two together.
    pub(super) fn blank(&mut self) {
        if !self.place.drawn || self.ends_blank {
            return;
        }
        let quoted = self
            .containers
            .iter()
            .any(|container| matches!(container, Container::Quote));
        let (content, copy) = if quoted {
            // The marker stays for the line it belongs to.
            let (content, copy) = self.new_line(Wrap::Word, false).into_parts();
            (content, Some(CopyLine::Text(copy)))
        } else {
            let content = Content::Spans {
                prefix: Vec::new(),
                text: Vec::new(),
            };
            (content, None)
        };
        self.push(content, copy);
        self.ends_blank = true;
    }

    /// The blank line between two items of a list, which the source need not have.
    pub(super) fn spacer(&mut self) {
        let before = self.lines.len();
        self.blank();
        if let Some(line) = self.lines.get_mut(before) {
            line.copy = Some(Box::new(CopyLine::Spacer));
        }
    }

    fn push(&mut self, content: Content, copy: Option<CopyLine>) {
        let number = self.take_number();
        let mut line = LogicalLine::new(content, Fill::After(Style::default()));
        line.copy = copy.map(Box::new);
        self.push_line(line.with_number(number));
    }

    fn push_line(&mut self, line: LogicalLine) {
        self.lines.push(line);
        self.place.drawn = true;
    }
}
