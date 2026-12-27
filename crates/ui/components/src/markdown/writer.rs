//! Parser events to logical lines: blocks, nesting, inline styles and comments.
//!
//! Derived from the `Writer` of OpenAI Codex, `codex-rs/tui/src/markdown_render.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it builds logical lines, which
//! are wrapped later, with list markers in their source and indents and quote bars in prefixes; it
//! runs on pulldown-cmark 0.13, hides HTML comments and sanitizes decoded text. Tables, math,
//! images, task lists, file links and copy annotations are left out.

use super::{HighlightCache, without_comments};
use crate::projection::{Content, Fill, LogicalLine, Wrap};
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use miso_core::text::one_line;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Tag, TagEnd};
use ratatui::style::Style;
use ratatui::text::Span;

/// As a plain answer's (`ANSWER_GUTTER` in the projection).
const GUTTER: &str = "⏺ ";
const GUTTER_INDENT: &str = "  ";

/// A block that every line inside it is drawn in.
enum Container {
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

/// The line being written.
struct OpenLine {
    first: Vec<Span<'static>>,
    rest: Vec<Span<'static>>,
    text: Vec<Span<'static>>,
    wrap: Wrap,
}

pub(super) struct Writer<'t> {
    theme: &'t UiTheme,
    lines: Vec<LogicalLine>,
    open: Option<OpenLine>,
    containers: Vec<Container>,
    lists: Vec<List>,
    /// Each includes those before it.
    styles: Vec<Style>,
    link: Option<Link>,
    /// The text of the code or HTML block being read.
    block: Option<String>,
    /// What the fence of that code block says.
    fence: String,
    code: &'t mut HighlightCache,
    /// A block ended: the next one stands a blank line apart.
    needs_blank: bool,
    /// The last line is such a blank one.
    ends_blank: bool,
}

impl<'t> Writer<'t> {
    pub(super) fn new(theme: &'t UiTheme, code: &'t mut HighlightCache) -> Self {
        Self {
            theme,
            lines: Vec::new(),
            open: None,
            containers: Vec::new(),
            lists: Vec::new(),
            styles: Vec::new(),
            link: None,
            block: None,
            fence: String::new(),
            code,
            needs_blank: false,
            ends_blank: false,
        }
    }

    pub(super) fn run<'a>(mut self, events: impl Iterator<Item = Event<'a>>) -> Vec<LogicalLine> {
        for event in events {
            match event {
                Event::Start(tag) => self.start(tag),
                Event::End(tag) => self.end(tag),
                Event::Text(text) => match &mut self.block {
                    Some(block) => block.push_str(&text),
                    None => self.text(&text, self.style()),
                },
                Event::Code(code) => {
                    self.text(&code, self.style().patch(self.theme.markdown.code));
                }
                Event::Html(html) => {
                    if let Some(block) = &mut self.block {
                        block.push_str(&html);
                    }
                }
                Event::InlineHtml(html) => {
                    if !html.starts_with("<!--") {
                        self.text(&html, self.style());
                    }
                }
                Event::SoftBreak | Event::HardBreak => self.flush(),
                Event::Rule => {
                    self.start_block();
                    self.blank();
                    self.text("———", self.style());
                    self.flush();
                    self.needs_blank = true;
                }
                // Their options are off.
                _ => {}
            }
        }
        self.flush();
        if self.ends_blank {
            self.lines.pop();
        }
        self.lines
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
                self.blank();
                self.needs_blank = false;
                match kind {
                    CodeBlockKind::Indented => {
                        self.containers.push(Container::IndentedCode);
                        self.fence.clear();
                    }
                    CodeBlockKind::Fenced(info) => self.fence = info.into_string(),
                }
                self.block = Some(String::new());
            }
            Tag::HtmlBlock => {
                self.flush();
                self.block = Some(String::new());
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
            Tag::Emphasis => self.push_style(markdown.emphasis),
            Tag::Strong => self.push_style(markdown.strong),
            Tag::Strikethrough => self.push_style(markdown.strikethrough),
            Tag::Link { dest_url, .. } => {
                self.push_style(markdown.link);
                self.link = Some(Link {
                    url: one_line(&dest_url),
                    label: String::new(),
                });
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
            TagEnd::CodeBlock => self.end_code_block(),
            TagEnd::HtmlBlock => self.end_html_block(),
            TagEnd::List(_) => {
                self.lists.pop();
                self.end_block();
            }
            TagEnd::Item => self.end_item(),
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => self.end_link(),
            _ => {}
        }
    }

    fn style(&self) -> Style {
        // A plain answer's text style.
        self.styles
            .last()
            .copied()
            .unwrap_or(self.theme.item_card_body)
    }

    fn push_style(&mut self, style: Style) {
        self.styles.push(self.style().patch(style));
    }

    fn start_block(&mut self) {
        self.flush();
        if std::mem::take(&mut self.needs_blank) {
            self.blank();
        }
    }

    fn end_block(&mut self) {
        self.flush();
        self.needs_blank = true;
    }

    fn start_heading(&mut self, level: HeadingLevel) {
        self.start_block();
        self.push_style(self.theme.markdown.headings[level as usize - 1]);
        let marker = format!("{} ", "#".repeat(level as usize));
        self.text(&marker, self.style());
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
            self.blank();
        }
        self.needs_blank = false;
        // Numbers line up on their dots, four cells further in at each depth.
        let pad = (depth * 4 - 1).saturating_sub(marker.chars().count().max(3));
        self.containers.push(Container::Item {
            pad,
            marker_width: marker.chars().count(),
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

    fn end_link(&mut self) {
        let style = self.style();
        self.styles.pop();
        let Some(Link { url, label }) = self.link.take() else {
            return;
        };
        if url.is_empty() || url == label {
            return;
        }
        if label.is_empty() {
            self.text(&url, style);
        } else {
            self.text(" (", self.style());
            self.text(&url, style);
            self.text(")", self.style());
        }
    }

    fn end_code_block(&mut self) {
        let code = self.block.take().unwrap_or_default();
        let style = self.style().patch(self.theme.pre_text);
        let theme = self.theme.markdown.code_theme;
        let lines = self.code.highlight(&code, &self.fence, theme);
        let plain = || {
            let span = |line: &str| vec![Span::raw(line.to_string())];
            code.lines().map(span).collect()
        };
        for spans in lines.unwrap_or_else(plain) {
            let spans = spans.into_iter();
            self.open_line(Wrap::Character)
                .text
                .extend(spans.map(|span| Span::styled(span.content, style.patch(span.style))));
            self.flush();
        }
        if matches!(self.containers.last(), Some(Container::IndentedCode)) {
            self.containers.pop();
        }
        self.needs_blank = true;
    }

    fn end_html_block(&mut self) {
        let html = without_comments(&self.block.take().unwrap_or_default());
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
        self.needs_blank = true;
    }

    /// Adds `text`, which may hold decoded entities, to the open line.
    fn text(&mut self, text: &str, style: Style) {
        let text = sanitize_terminal_text(text);
        if let Some(link) = &mut self.link {
            link.label.push_str(&text);
        }
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                self.flush();
            }
            if !part.is_empty() {
                self.open_line(Wrap::Word)
                    .text
                    .push(Span::styled(part.to_string(), style));
                self.needs_blank = false;
            }
        }
    }

    /// The open line, started if there is none.
    fn open_line(&mut self, wrap: Wrap) -> &mut OpenLine {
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
        let gutter = if self.lines.is_empty() {
            GUTTER
        } else {
            GUTTER_INDENT
        };
        let mut line = OpenLine {
            first: vec![Span::styled(gutter, body)],
            rest: vec![Span::styled(GUTTER_INDENT, body)],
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

    fn flush(&mut self) {
        if let Some(OpenLine {
            first,
            rest,
            text,
            wrap,
        }) = self.open.take()
        {
            let content = Content::Styled {
                first,
                rest,
                text,
                wrap,
            };
            self.push(content);
            self.ends_blank = false;
        }
    }

    /// A blank line between blocks: never the first, and never two together.
    fn blank(&mut self) {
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
        self.lines
            .push(LogicalLine::new(content, Fill::After(Style::default())));
    }
}
