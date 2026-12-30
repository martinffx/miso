//! Parser events to logical lines: blocks, nesting, inline styles and comments.
//!
//! Derived from the `Writer` of OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it builds logical lines, which
//! are wrapped later, with list markers in their source and indents and quote bars in prefixes; it
//! runs on pulldown-cmark 0.13, hides HTML comments and sanitizes decoded text. Tables are drawn by
//! `table`. Its copy annotations say what `copy` needs; math, images, task lists and file links
//! are left out. Like Codex's `markdown.rs`, it draws a `markdown` fence that holds a table as
//! Markdown. For `review`, it draws the parts it is handed as their source instead.

mod emphasis;
mod lines;

use super::copy::{CopyLine, LineKind, Marks};
use super::html::web_destination;
use super::streaming::{BlockStart, Place};
use super::table::{Part, Table};
use super::{
    HighlightCache, OPTIONS, highlight, is_table_fence, show_unused_definitions, without_comments,
};
use crate::projection::{LogicalLine, Wrap};
use crate::text::{draws_nothing, sanitize_terminal_text};
use crate::theme::UiTheme;
use emphasis::kept_mark;
use lines::{Container, OpenLine};
use miso_core::text::one_line;
use pulldown_cmark::{
    CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd, TextMergeWithOffset,
};
use ratatui::style::Style;
use ratatui::text::Span;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

struct List {
    /// The next number of an ordered list.
    next: Option<u64>,
    /// The last item took several lines, so a blank one goes before the next.
    spaced: bool,
}

struct Link {
    url: String,
    label: String,
}

/// The code or HTML block being read, with its text so far.
enum Block {
    Code {
        /// What the fence says; `None` for an indented block.
        info: Option<String>,
        text: String,
    },
    Html(String),
}

impl Block {
    fn text_mut(&mut self) -> &mut String {
        match self {
            Self::Code { text, .. } | Self::Html(text) => text,
        }
    }
}

pub(super) struct Writer<'t> {
    theme: &'t UiTheme,
    /// The columns the lines are drawn in.
    width: u16,
    lines: Vec<LogicalLine>,
    place: Place,
    blocks: Vec<BlockStart>,
    open: Option<OpenLine>,
    containers: Vec<Container>,
    lists: Vec<List>,
    /// Each includes those before it, as drawn and as copied.
    styles: Vec<(Style, Marks)>,
    /// The open links, outermost first: a label can hold an autolink.
    links: Vec<Link>,
    block: Option<Block>,
    table: Option<Table>,
    code: &'t mut HighlightCache,
    /// The last line is a blank one between blocks.
    ends_blank: bool,
    /// For `review`: the parts of the source to draw as they stand, in order.
    as_source: Option<VecDeque<Range<usize>>>,
}

impl<'t> Writer<'t> {
    pub(super) fn new(
        theme: &'t UiTheme,
        width: u16,
        code: &'t mut HighlightCache,
        place: Place,
    ) -> Self {
        Self {
            theme,
            width,
            lines: Vec::new(),
            place,
            blocks: Vec::new(),
            open: None,
            containers: Vec::new(),
            lists: Vec::new(),
            styles: Vec::new(),
            links: Vec::new(),
            block: None,
            table: None,
            code,
            ends_blank: false,
            as_source: None,
        }
    }

    /// A writer that draws `as_source` as it stands and hides nothing of the rest.
    pub(super) fn new_review(
        theme: &'t UiTheme,
        width: u16,
        code: &'t mut HighlightCache,
        as_source: Vec<Range<usize>>,
    ) -> Self {
        // Nothing comes before the plan, so it takes no answer gutter.
        let place = Place {
            drawn: true,
            ..Place::default()
        };
        Self {
            as_source: Some(as_source.into()),
            // Nor a blank line before a code block that opens it.
            ends_blank: true,
            ..Self::new(theme, width, code, place)
        }
    }

    /// The lines that draw `source`, and where each of its blocks starts.
    pub(super) fn run(mut self, source: &str) -> (Vec<LogicalLine>, Vec<BlockStart>) {
        self.draw(source, false);
        self.flush();
        if self.ends_blank {
            self.lines.pop();
        }
        (self.lines, self.blocks)
    }

    /// `in_markdown_fence` is set for the text of one, where a fence stays code.
    fn draw(&mut self, source: &str, in_markdown_fence: bool) {
        let review = self.as_source.is_some();
        // A review draws a definition as its source, so none is rewritten.
        let source = if review {
            Cow::Borrowed(source)
        } else {
            show_unused_definitions(source)
        };
        let events = Parser::new_ext(&source, OPTIONS).into_offset_iter();
        let mut depth = 0;
        // What is before this was drawn as its source.
        let mut drawn_to = 0;
        // Where the top-level block being drawn started, to draw it again if it does not fit.
        let mut top = (self.lines.len(), self.place, self.ends_blank);
        // Decoded pieces join, so that an escape sequence an entity spells is stripped whole.
        for (event, range) in TextMergeWithOffset::new(events) {
            match event {
                Event::End(_) => depth -= 1,
                _ if depth == 0 && !in_markdown_fence => {
                    drawn_to = self.draw_sources(&source, range.start).max(drawn_to);
                    top = (self.lines.len(), self.place, self.ends_blank);
                    self.blocks.push(BlockStart {
                        source: range.start,
                        lines: self.lines.len(),
                        place: (!self.ends_blank).then_some(self.place),
                    });
                }
                _ => {}
            }
            depth += usize::from(matches!(event, Event::Start(_)));
            if range.start < drawn_to {
                continue;
            }
            let block = range.clone();
            match event {
                Event::Start(Tag::TableRow) => {
                    if let Some(table) = &mut self.table {
                        table.start_row(&source[range]);
                    }
                }
                Event::Start(tag) => match kept_mark(tag.to_end(), &source, &range) {
                    Some(mark) if review => self.start_marked(&tag, mark),
                    _ => self.start(tag),
                },
                Event::End(TagEnd::CodeBlock) => match &mut self.block {
                    Some(Block::Code {
                        info: Some(info),
                        text,
                    }) if !review
                        && !in_markdown_fence
                        && is_table_fence(info, text, &source[range]) =>
                    {
                        let text = std::mem::take(text);
                        self.block = None;
                        self.draw(&text, true);
                    }
                    _ => self.end(TagEnd::CodeBlock),
                },
                Event::End(tag) => {
                    if let Some(mark) = kept_mark(tag, &source, &range).filter(|_| review) {
                        self.text(mark, self.style());
                    }
                    self.end(tag);
                }
                Event::Text(text) => match &mut self.block {
                    Some(block) => block.text_mut().push_str(&text),
                    None => self.text(&text, self.style()),
                },
                Event::Code(code) => self.inline_code(&code),
                Event::Html(html) => {
                    if let Some(block) = &mut self.block {
                        block.text_mut().push_str(&html);
                    }
                }
                Event::InlineHtml(html) => {
                    if !html.starts_with("<!--") {
                        self.text(&html, self.style());
                    }
                }
                Event::SoftBreak => self.flush(),
                Event::HardBreak => {
                    if let Some(line) = &mut self.open {
                        line.copy.hard_break = true;
                    }
                    self.flush();
                }
                Event::Rule => {
                    self.start_block();
                    self.blank();
                    self.text("———", self.style());
                    self.open_line(Wrap::Word).copy.kind = LineKind::Rule;
                    self.flush();
                    self.place.needs_blank = true;
                }
                // Their options are off.
                _ => {}
            }
            if review && depth == 0 && self.overflows(top.0) {
                self.lines.truncate(top.0);
                (self.place, self.ends_blank) = (top.1, top.2);
                self.draw_source(&source[block]);
            }
        }
        self.draw_sources(&source, source.len());
    }

    /// Draws the parts that are to stand as their source and start by `by`, and says where the
    /// last of them ends.
    fn draw_sources(&mut self, source: &str, by: usize) -> usize {
        let mut end = 0;
        while let Some(part) = self
            .as_source
            .as_mut()
            .and_then(|parts| parts.pop_front_if(|part| part.start <= by))
        {
            end = part.end;
            self.draw_source(&source[part]);
        }
        end
    }

    fn draw_source(&mut self, text: &str) {
        self.start_block();
        let style = self.style().patch(self.theme.pre_text);
        for typed in text.trim_end_matches('\n').split('\n') {
            let line = self.open_line(Wrap::Character);
            line.copy.kind = LineKind::Code("".into());
            if !typed.is_empty() {
                line.text.push(Span::styled(typed.to_string(), style));
            }
            self.flush();
        }
        self.end_block();
    }

    /// Whether a line from `from` on would not be drawn whole: wider than the view, which cuts it
    /// off (containers and tables can take more than there is), or holding a character that a
    /// change of style left without a cell.
    fn overflows(&self, from: usize) -> bool {
        let width = usize::from(self.width);
        width > 0
            && self.lines[from..].iter().any(|line| {
                line.rows(self.width).iter().any(|row| {
                    // A sound mark is drawn in a cell the row's width leaves out.
                    let marks = row.spans.iter().flat_map(|span| span.content.chars());
                    let marks = marks.filter(|c| matches!(c, '\u{ff9e}' | '\u{ff9f}'));
                    let unseen = |span: &Span<'_>| span.content.graphemes(true).any(draws_nothing);
                    row.width() + marks.count() > width || row.spans.iter().any(unseen)
                })
            })
    }

    fn start(&mut self, tag: Tag<'_>) {
        let markdown = &self.theme.markdown;
        match tag {
            Tag::Paragraph => self.start_block(),
            Tag::Heading { level, .. } => self.start_heading(level),
            Tag::BlockQuote(_) => {
                self.start_block();
                self.push_style(markdown.quote);
                self.containers.push(Container::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let info = match kind {
                    CodeBlockKind::Indented => {
                        self.containers.push(Container::IndentedCode);
                        None
                    }
                    CodeBlockKind::Fenced(info) => Some(info.into_string()),
                };
                self.block = Some(Block::Code {
                    info,
                    text: String::new(),
                });
            }
            Tag::HtmlBlock => {
                self.flush();
                self.block = Some(Block::Html(String::new()));
            }
            Tag::List(next) => {
                if self.lists.is_empty() {
                    self.start_block();
                } else {
                    self.flush();
                }
                self.lists.push(List {
                    next,
                    spaced: false,
                });
            }
            Tag::Item => self.start_item(),
            Tag::Emphasis => {
                self.push_style(markdown.emphasis);
                self.mark(|marks| marks.emphasis = true);
            }
            Tag::Strong => {
                self.push_style(markdown.strong);
                self.mark(|marks| marks.strong = true);
            }
            Tag::Strikethrough => {
                self.push_style(markdown.strikethrough);
                self.mark(|marks| marks.strikethrough = true);
            }
            Tag::Link { dest_url, .. } => {
                self.push_style(markdown.link);
                let url = one_line(&dest_url);
                // A link inside a link's label is part of the outer one.
                let web = web_destination(&url).map(Into::into);
                self.mark(|marks| marks.link = marks.link.take().or(web));
                self.links.push(Link {
                    url,
                    label: String::new(),
                });
            }
            Tag::Table(alignments) => {
                self.start_block();
                self.table = Some(Table::new(alignments));
            }
            Tag::TableCell => {
                if let Some(table) = &mut self.table {
                    table.start_cell();
                }
            }
            // An image draws its alt text, and the options of the others are off.
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.end_block(),
            TagEnd::Heading(_) => {
                self.styles.pop();
                self.end_block();
            }
            TagEnd::BlockQuote(_) => {
                self.end_block();
                self.styles.pop();
                self.containers.pop();
            }
            TagEnd::CodeBlock | TagEnd::HtmlBlock => match self.block.take() {
                Some(Block::Code { info, text }) => self.end_code_block(info.as_deref(), &text),
                Some(Block::Html(html)) => self.end_html_block(&html),
                None => {}
            },
            TagEnd::List(_) => {
                self.lists.pop();
                self.end_block();
            }
            TagEnd::Item => self.end_item(),
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => self.end_link(),
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.end_header();
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    table.end_row();
                }
            }
            TagEnd::Table => self.end_table(),
            _ => {}
        }
    }

    fn start_block(&mut self) {
        self.flush();
        if std::mem::take(&mut self.place.needs_blank) {
            self.blank();
        }
    }

    fn end_block(&mut self) {
        self.flush();
        self.place.needs_blank = true;
    }

    fn start_heading(&mut self, level: HeadingLevel) {
        self.start_block();
        self.push_style(self.theme.markdown.headings[level as usize - 1]);
        let marker = format!("{} ", "#".repeat(level as usize));
        self.text(&marker, self.style());
        self.open_line(Wrap::Word).copy.kind = LineKind::Heading(marker.len());
    }

    fn start_item(&mut self) {
        self.flush();
        // An item that opens with a list still shows its own marker.
        let unmarked = |container: &Container| {
            matches!(
                container,
                Container::Item {
                    marker: Some(_),
                    ..
                }
            )
        };
        if self.containers.iter().any(unmarked) {
            self.open_line(Wrap::Word);
            self.flush();
        }
        let depth = self.lists.len();
        let Some(list) = self.lists.last_mut() else {
            return;
        };
        let spaced = std::mem::take(&mut list.spaced);
        let (marker, style) = match &mut list.next {
            Some(number) => {
                let marker = format!("{number}. ");
                *number = number.saturating_add(1);
                (marker, self.theme.markdown.ordered_marker)
            }
            None => ("• ".to_string(), Style::default()),
        };
        if spaced {
            self.spacer();
        }
        self.place.needs_blank = false;
        // Numbers line up on their dots, four cells further in at each depth.
        let pad = (depth * 4 - 1).saturating_sub(marker.chars().count().max(3));
        self.containers.push(Container::Item {
            pad,
            copy_marker: marker.replace('•', "-"),
            marker: Some(Span::styled(marker, self.style().patch(style))),
            start: self.lines.len(),
        });
    }

    fn end_item(&mut self) {
        if let Some(Container::Item {
            marker: Some(_), ..
        }) = self.containers.last()
        {
            self.open_line(Wrap::Word);
        }
        self.flush();
        if let Some(Container::Item { start, .. }) = self.containers.pop()
            && self.lines.len() - start > 1
            && let Some(list) = self.lists.last_mut()
        {
            list.spaced = true;
        }
    }

    fn end_code_block(&mut self, info: Option<&str>, code: &str) {
        self.blank();
        let style = self.style().patch(self.theme.pre_text);
        // The fence is not drawn, so a word holding more than a language's name can is not copied
        // from it.
        let word = highlight::language(info.unwrap_or_default());
        let named = |word: &str| {
            word.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "+-#._".contains(ch))
        };
        let language: Arc<str> = if named(word) { word } else { "" }.into();
        let theme = self.theme.markdown.code_theme;
        let lines = self.code.highlight(code, info.unwrap_or_default(), theme);
        let plain = || {
            let span = |line: &str| vec![Span::raw(line.to_string())];
            code.lines().map(span).collect()
        };
        // The model reads the fence's word, so a review shows it.
        let label = info.filter(|word| self.as_source.is_some() && !word.is_empty());
        let mut label_prefixes = label.map(|word| self.draw_label(word));
        for spans in lines.unwrap_or_else(plain) {
            let spans = spans.into_iter();
            let line = self.open_line(Wrap::Character);
            // The first row of code copies the marker the label took.
            if let Some((prefix, item_prefix)) = label_prefixes.take() {
                (line.copy.prefix, line.copy.item_prefix) = (prefix, item_prefix);
            }
            line.copy.kind = LineKind::Code(Arc::clone(&language));
            line.text
                .extend(spans.map(|span| Span::styled(span.content, style.patch(span.style))));
            self.flush();
        }
        if info.is_none() {
            self.containers.pop();
        }
        self.place.needs_blank = true;
    }

    /// Draws a fence's word on its own row, which is not copied: the copied fence says it. Returns
    /// the prefix and item prefix the row would copy with.
    fn draw_label(&mut self, word: &str) -> (String, String) {
        let style = self.style().patch(self.theme.muted);
        let line = self.open_line(Wrap::Character);
        line.text.push(Span::styled(word.to_string(), style));
        let prefixes = (line.copy.prefix.clone(), line.copy.item_prefix.clone());
        self.flush();
        if let Some(line) = self.lines.last_mut() {
            line.copy = Some(Box::new(CopyLine::Spacer));
        }
        prefixes
    }

    fn end_html_block(&mut self, html: &str) {
        let html = without_comments(html);
        if html.trim().is_empty() {
            return;
        }
        self.start_block();
        let style = self.style();
        for line in html.lines() {
            self.open_line(Wrap::Word)
                .text
                .push(Span::styled(line.to_string(), style));
            self.flush();
        }
        self.place.needs_blank = true;
    }

    fn end_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let drawn = table.draw(self.room(), self.theme);
        // A rule takes the number of the row above it.
        let mut row = 0;
        let alignments = drawn.alignments;
        for part in drawn.parts {
            match part {
                Part::Row(lines) => {
                    row = self.take_number();
                    for line in lines {
                        self.push_unwrapped(line, &alignments, row);
                    }
                }
                Part::Typed(lines) => {
                    row = self.take_number();
                    for line in lines {
                        self.open_line(Wrap::Word).text.extend(line.spans);
                        self.flush_table_row(&alignments, line.fragments, row);
                    }
                }
                Part::Rule(line) => self.push_unwrapped(line, &alignments, row),
            }
        }
        for cell in drawn.prose {
            self.open_line(Wrap::Word)
                .extend_marked(cell.spans, cell.runs);
            self.flush();
        }
        self.place.needs_blank = true;
    }

    fn inline_code(&mut self, code: &str) {
        let style = self.style().patch(self.theme.markdown.code);
        let mut marks = self.marks();
        marks.code = true;
        let code = sanitize_terminal_text(code);
        for link in &mut self.links {
            link.label.push_str(&code);
        }
        if let Some(table) = &mut self.table {
            return table.text(&code, style, &marks);
        }
        // Code spans have spaces for their line endings.
        if !code.is_empty() {
            self.open_line(Wrap::Word)
                .push_marked(Span::styled(code.to_string(), style), &marks);
            self.place.needs_blank = false;
        }
    }

    /// Adds `text`, which may hold decoded entities, to the open line or table cell.
    fn text(&mut self, text: &str, style: Style) {
        let text = sanitize_terminal_text(text);
        for link in &mut self.links {
            link.label.push_str(&text);
        }
        let marks = self.marks();
        if let Some(table) = &mut self.table {
            table.text(&text, style, &marks);
            return;
        }
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                self.flush();
            }
            if !part.is_empty() {
                self.open_line(Wrap::Word)
                    .push_marked(Span::styled(part.to_string(), style), &marks);
                self.place.needs_blank = false;
            }
        }
    }
}
