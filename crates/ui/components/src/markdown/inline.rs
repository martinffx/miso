//! A Thought's text without its inline Markdown.
//!
//! It cuts the markers out of the source rather than rebuilding it from the parser's events, so
//! line breaks, indents and block markers stay as typed.

use super::without_comments;
use crate::text::sanitize_terminal_text;
use miso_core::text::one_line;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::ops::Range;

/// `source` without emphasis and code markers, link syntax and comments. `source` is untrusted.
pub(crate) fn inline(source: &str) -> String {
    let kept = strip(&sanitize_terminal_text(source), true);
    // A comment on a line of its own leaves blank ones at the ends of the title.
    kept.trim_start_matches('\n').trim_end().to_string()
}

/// An open link or image.
struct Label {
    /// Where its label starts and, so far, ends.
    text: Range<usize>,
    /// Empty for an image, which shows its alt text alone.
    url: String,
}

/// A part of the source and what is written in its place.
type Edit = (Range<usize>, String);

/// `again` reads once more what an HTML block's comments hid from the parser.
fn strip(source: &str, again: bool) -> String {
    let mut edits: Vec<Edit> = Vec::new();
    let mut labels: Vec<Label> = Vec::new();
    let parser = Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH);
    for (event, range) in parser.into_offset_iter() {
        let Range { start, end } = range;
        if !matches!(event, Event::End(TagEnd::Link | TagEnd::Image))
            && let Some(label) = labels.last_mut()
        {
            label.text.end = label.text.end.max(end);
        }
        // How many of `marker` open the element.
        let run = |marker| end - start - source[start..end].trim_start_matches(marker).len();
        let cut = |range| (range, String::new());
        let marks = |width| [cut(start..start + width), cut(end - width..end)];
        match event {
            Event::Start(Tag::Emphasis) => edits.extend(marks(1)),
            Event::Start(Tag::Strong) => edits.extend(marks(2)),
            Event::Start(Tag::Strikethrough) => edits.extend(marks(run('~'))),
            Event::Code(_) => {
                let width = run('`');
                let code = &source[start + width..end - width];
                // One space each side only holds the backticks apart.
                let padded =
                    code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty();
                edits.extend(marks(width + usize::from(padded)));
            }
            Event::InlineHtml(html) if html.starts_with("<!--") => edits.push(cut(start..end)),
            Event::Start(Tag::Link { dest_url, .. }) => {
                // A link's `[` or an autolink's `<`.
                edits.push(cut(start..start + 1));
                labels.push(Label {
                    text: start + 1..start + 1,
                    // An entity can spell an escape.
                    url: one_line(&sanitize_terminal_text(&dest_url)),
                });
            }
            Event::Start(Tag::Image { .. }) => {
                edits.push(cut(start..start + 2));
                labels.push(Label {
                    text: start + 2..start + 2,
                    url: String::new(),
                });
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some(Label { text, url }) = labels.pop() {
                    let tail = text.end..end;
                    let address = if url.is_empty() || url == source[text.clone()] {
                        String::new()
                    } else if text.is_empty() {
                        url
                    } else {
                        format!(" ({url})")
                    };
                    edits.push((tail, address));
                }
            }
            Event::Start(Tag::HtmlBlock) => {
                let html = &source[start..end];
                let mut kept = without_comments(html);
                if kept != html {
                    // With nothing left, its containers' markers would join the next line.
                    let from = if kept.is_empty() {
                        source[..start].rfind('\n').map_or(0, |at| at + 1)
                    } else {
                        start
                    };
                    if again {
                        kept = strip(&kept, false);
                    }
                    edits.push((from..end, kept));
                }
            }
            _ => {}
        }
    }
    apply(source, edits)
}

/// `source` with each of `edits`, which do not overlap, made.
fn apply(source: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut kept = String::with_capacity(source.len());
    let mut at = 0;
    for (range, replacement) in edits {
        kept.push_str(&source[at..range.start]);
        kept.push_str(&replacement);
        at = range.end;
    }
    kept.push_str(&source[at..]);
    kept
}
