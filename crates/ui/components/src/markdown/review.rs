//! Markdown as the user approves it. The model gets the source, so nothing in it may go unseen: a
//! top-level block that the writer would not draw in full is drawn as its source, and characters
//! that draw nothing are escapes. What a block holds is decided from the parser's events: every
//! byte is text the writer draws as it stands, or syntax of an element it is in.

use super::writer::Writer;
use super::{HighlightCache, OPTIONS, highlight};
use crate::projection::LogicalLine;
use crate::text::approval_text;
use crate::theme::UiTheme;
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Parser, Tag, TagEnd};
use ratatui::text::Line;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

/// The deepest nesting that is drawn: each level indents every line in it.
const MAX_DEPTH: usize = 16;

/// The rows that show all of `markdown` in `width` columns, rendered where that hides nothing.
pub fn review_rows(markdown: &str, theme: &UiTheme, width: u16) -> Vec<Line<'static>> {
    review_lines(markdown, theme, width, &mut HighlightCache::default())
        .iter()
        .flat_map(|line| line.rows(width))
        .collect()
}

/// [`review_rows`] before wrapping, for the Transcript.
pub(crate) fn review_lines(
    markdown: &str,
    theme: &UiTheme,
    width: u16,
    code: &mut HighlightCache,
) -> Vec<LogicalLine> {
    let source = escape_hidden(markdown);
    let as_source = as_source(&source, theme, code);
    Writer::new_review(theme, width, code, as_source)
        .run(&source)
        .0
}

/// `source` with every character that draws nothing, or moves what follows, as an escape. Three
/// ordinary cases are not: a tab draws as spaces, CRLF as a line end, and the one U+FE0F that
/// asks for an emoji is left out, as the wrap would count it one column short.
fn escape_hidden(source: &str) -> String {
    let source = source.replace("\r\n", "\n");
    let moves = |c: char| {
        !matches!(c, '\n' | '\t')
            && (c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}'))
    };
    let mut shown = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut before = None;
    while let Some(c) = chars.next() {
        if moves(c) {
            shown.push_str(&format!("\\u{{{:X}}}", u32::from(c)));
        } else if c != '\u{fe0f}'
            || !before.is_some_and(|base| takes_emoji_selector(base, chars.peek()))
        {
            shown.push(c);
        }
        before = Some(c);
    }
    // Only what draws nothing is left for this: it would drop the characters that move.
    approval_text(&shown)
}

/// Whether U+FE0F after `base`, and before `next`, picks its emoji form. An ASCII base only does
/// so in a keycap.
fn takes_emoji_selector(base: char, next: Option<&char>) -> bool {
    let width = |selector: char| format!("{base}{selector}").width();
    (!base.is_ascii() || next == Some(&'\u{20e3}')) && width('\u{fe0f}') > width('\u{fe0e}')
}

/// An element the parser is in, by what of its source the writer leaves out.
enum Open {
    Quote,
    Heading,
    /// With the number the writer gives its next item.
    List(Option<u64>),
    Emphasis,
    /// `rule` is set where the delimiter row is.
    Table {
        rule: bool,
    },
    FencedCode,
    /// `tail` is where what follows the label starts.
    Link {
        tail: usize,
    },
    Other,
}

impl Open {
    fn syntax(&self) -> &'static str {
        match self {
            Self::Quote => ">",
            Self::Heading => "#=-",
            Self::Emphasis => "*_~",
            Self::Table { rule: false } => "|",
            Self::Table { rule: true } => "|-:",
            Self::FencedCode => "`~",
            Self::List(_) | Self::Link { .. } | Self::Other => "",
        }
    }
}

struct Check<'a> {
    source: &'a str,
    theme: &'a UiTheme,
    code: &'a mut HighlightCache,
    open: Vec<Open>,
    /// The bytes before this are drawn or are syntax.
    at: usize,
    /// The writer draws all of the block being read.
    faithful: bool,
}

/// The parts of `source` to draw as they stand, in order: top-level blocks the writer would not
/// draw in full, and whatever is in no block, such as link definitions.
fn as_source(source: &str, theme: &UiTheme, code: &mut HighlightCache) -> Vec<Range<usize>> {
    let mut check = Check {
        source,
        theme,
        code,
        open: Vec::new(),
        at: 0,
        faithful: true,
    };
    let mut ranges = Vec::new();
    // Where the last top-level block ended, and where the one being read starts.
    let (mut end, mut start) = (0, 0);
    for (event, range) in Parser::new_ext(source, OPTIONS).into_offset_iter() {
        if check.open.is_empty() && !matches!(event, Event::End(_)) {
            ranges.extend(left_over(source, end..range.start));
            start = line_start(source, range.start).max(end);
            check.at = range.start;
        }
        check.read(event, range.clone());
        if check.open.is_empty() {
            if !std::mem::replace(&mut check.faithful, true) {
                ranges.push(start..range.end);
            }
            end = range.end;
        }
    }
    ranges.extend(left_over(source, end..source.len()));
    ranges
}

/// The lines of `between` that hold something, being in no block.
fn left_over(source: &str, between: Range<usize>) -> Option<Range<usize>> {
    let text = &source[between.clone()];
    let first = text.find(|c: char| !c.is_whitespace())?;
    let start = line_start(source, between.start + first).max(between.start);
    Some(start..between.start + text.trim_end().len())
}

fn line_start(source: &str, at: usize) -> usize {
    source[..at].rfind('\n').map_or(0, |newline| newline + 1)
}

impl Check<'_> {
    fn read(&mut self, event: Event<'_>, range: Range<usize>) {
        let source = self.source;
        let slice = &source[range.clone()];
        match event {
            Event::End(tag) => {
                match self.open.last() {
                    Some(&Open::Link { tail }) => self.syntax_up_to(tail),
                    _ => self.syntax_up_to(range.end),
                }
                self.at = self.at.max(range.end);
                self.open.pop();
                if tag == TagEnd::TableHead
                    && let Some(Open::Table { rule }) = self.open.last_mut()
                {
                    *rule = true;
                }
                return;
            }
            _ => self.syntax_up_to(range.start),
        }
        match event {
            Event::Start(tag) => {
                self.at = self.at.max(range.start);
                let open = self.start(tag, range);
                self.open.push(open);
                self.faithful &= self.open.len() <= MAX_DEPTH;
                return;
            }
            Event::Text(text) => self.faithful &= *text == *slice,
            // Line endings in a span are drawn as spaces.
            Event::Code(code) => {
                let typed = slice.trim_matches('`');
                self.faithful &= typed.split_whitespace().eq(code.split_whitespace());
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                self.faithful &= *html == *slice && !html.contains("<!--");
            }
            Event::SoftBreak | Event::HardBreak | Event::Rule => {}
            _ => self.faithful = false,
        }
        self.at = self.at.max(range.end);
    }

    /// Takes what is left up to `to` as syntax, which only what is open can account for.
    fn syntax_up_to(&mut self, to: usize) {
        if !self.faithful || to <= self.at {
            return;
        }
        for (at, c) in self.source[self.at..to].char_indices() {
            let escapes = c == '\\'
                && self.source[self.at + at + 1..]
                    .starts_with(|next: char| next.is_ascii_punctuation());
            if !(c.is_whitespace() || escapes || self.open.iter().any(|o| o.syntax().contains(c))) {
                self.faithful = false;
                return;
            }
        }
        self.at = to;
    }

    fn start(&mut self, tag: Tag<'_>, range: Range<usize>) -> Open {
        let slice = &self.source[range.clone()];
        match tag {
            Tag::Paragraph | Tag::HtmlBlock | Tag::TableHead | Tag::TableCell => Open::Other,
            Tag::Heading { .. } => Open::Heading,
            Tag::BlockQuote(_) => Open::Quote,
            Tag::List(next) => Open::List(next),
            Tag::Item => {
                self.marker(slice, range.start);
                Open::Other
            }
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough => Open::Emphasis,
            Tag::Table(_) => Open::Table { rule: false },
            Tag::TableRow => {
                if let Some(Open::Table { rule }) = self.open.last_mut() {
                    *rule = false;
                }
                Open::Other
            }
            Tag::CodeBlock(CodeBlockKind::Indented) => Open::Other,
            Tag::CodeBlock(CodeBlockKind::Fenced(_)) => {
                let fence = slice.split('\n').next().unwrap_or_default();
                let info = fence.trim_start().trim_start_matches(['`', '~']).trim();
                self.faithful &= self.is_language(info);
                self.at = range.start + fence.len();
                Open::FencedCode
            }
            Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            } => {
                // Only a link that is drawn with all it holds: its label and its address as typed.
                let tail = match link_type {
                    LinkType::Inline
                        if title.is_empty()
                            && slice.starts_with('[')
                            && slice.len() > "[]()".len()
                            && slice.ends_with(&format!("]({dest_url})")) =>
                    {
                        Some(range.end - dest_url.len() - "]()".len())
                    }
                    LinkType::Autolink | LinkType::Email if slice == format!("<{dest_url}>") => {
                        Some(range.end - ">".len())
                    }
                    _ => None,
                };
                self.faithful &= tail.is_some();
                self.at = range.start + 1;
                Open::Link {
                    tail: tail.unwrap_or(range.end),
                }
            }
            // An image draws no address, and the options of the others are off.
            _ => {
                self.faithful = false;
                Open::Other
            }
        }
    }

    /// The marker of the item `slice`, which the writer replaces: a number must be the one it
    /// draws.
    fn marker(&mut self, slice: &str, start: usize) {
        let typed = slice.trim_start();
        let skipped = slice.len() - typed.len();
        let width = match self.open.last_mut() {
            Some(Open::List(Some(number))) => {
                let drawn = number.to_string();
                *number = number.saturating_add(1);
                let delimited = typed
                    .strip_prefix(&drawn)
                    .is_some_and(|rest| rest.starts_with(['.', ')']));
                self.faithful &= delimited;
                drawn.len() + 1
            }
            _ => {
                self.faithful &= typed.starts_with(['-', '+', '*']);
                1
            }
        };
        if self.faithful {
            self.at = start + skipped + width;
        }
    }

    /// Whether a fence that says `info` names a language and no more, which the writer draws
    /// above the code.
    fn is_language(&mut self, info: &str) -> bool {
        let theme = self.theme.markdown.code_theme;
        highlight::language(info) == info
            && (matches!(info, "" | "text" | "plaintext")
                || self.code.highlight("", info, theme).is_some())
    }
}
