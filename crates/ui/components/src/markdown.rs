//! Markdown answers as logical lines. Pure: no IO.

pub(crate) mod copy;
mod fences;
pub(crate) mod highlight;
mod html;
mod inline;
mod table;
mod table_width;
mod writer;

pub(crate) use highlight::HighlightCache;
pub use html::render_html;
pub(crate) use inline::inline;

use crate::projection::LogicalLine;
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TextMergeWithOffset};
use std::borrow::Cow;
use std::collections::HashSet;
use writer::Writer;

/// The most passes of [`show_unused_definitions`], each of which parses the whole source.
const DEFINITION_PASSES: usize = 8;

/// The lines that draw `source` in `width` columns, the answer gutter on the first. `source` is
/// untrusted. `code` keeps the colours of its code blocks. Only tables are laid out for the width,
/// which is unlimited when 0; the other lines wrap as they are drawn.
pub(crate) fn render(
    source: &str,
    theme: &UiTheme,
    width: u16,
    code: &mut HighlightCache,
) -> Vec<LogicalLine> {
    let source = sanitize_terminal_text(source);
    let source = fences::unwrap_tables(&source);
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    let source = show_unused_definitions(source, options);
    let events = Parser::new_ext(&source, options).into_offset_iter();
    // Decoded pieces join, so that an escape sequence an entity spells is stripped whole.
    Writer::new(&source, theme, width, code).run(TextMergeWithOffset::new(events))
}

/// `source` with the `[` of each link definition that no link or image uses escaped, so that it
/// draws as typed instead of vanishing. The parser knows only the first definition of a label, so a
/// repeat shows up in the next pass; repeats left after the last pass stay hidden.
fn show_unused_definitions(mut source: Cow<'_, str>, options: Options) -> Cow<'_, str> {
    for _ in 0..DEFINITION_PASSES {
        if !source.contains("]:") {
            break;
        }
        let mut events = Parser::new_ext(&source, options).into_offset_iter();
        if events.reference_definitions().iter().next().is_none() {
            break;
        }
        // Where the used definitions start.
        let mut used = HashSet::new();
        while let Some((event, _)) = events.next() {
            if let Event::Start(Tag::Link { link_type, id, .. } | Tag::Image { link_type, id, .. }) =
                event
                && matches!(
                    link_type,
                    LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut
                )
                && let Some(definition) = events.reference_definitions().get(&id)
            {
                used.insert(definition.span.start);
            }
        }
        let definitions = events.reference_definitions().iter();
        let starts: Vec<usize> = definitions.map(|(_, def)| def.span.start).collect();
        if starts.len() == used.len() {
            break;
        }
        let mut edits: Vec<(usize, String)> = Vec::with_capacity(starts.len());
        for start in starts {
            if !used.contains(&start) {
                edits.push((start, "\\".to_string()));
                continue;
            }
            // Escaped text above would take in a used definition as its next line, so it gets a
            // blank line, inside the same quotes.
            let line = source[..start].rfind('\n').map_or(0, |at| at + 1);
            let prefix = &source[line..start];
            if prefix.chars().all(|c| c == '>' || c.is_whitespace()) {
                edits.push((line, format!("{}\n", prefix.trim_end())));
            }
        }
        edits.sort_unstable_by_key(|(at, _)| *at);
        let mut shown = String::with_capacity(source.len() + edits.len());
        let mut copied = 0;
        for (at, inserted) in edits {
            shown.push_str(&source[copied..at]);
            shown.push_str(&inserted);
            copied = at;
        }
        shown.push_str(&source[copied..]);
        source = Cow::Owned(shown);
    }
    source
}

/// `html` without its comments, an unfinished one included, or the lines that held nothing else.
fn without_comments(html: &str) -> String {
    let mut kept = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        // `<!-->` is a whole comment, so its end may share the opener's dashes.
        let comment = &rest[start + 2..];
        rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
        let line_start = kept.rfind('\n').map_or(0, |at| at + 1);
        let (tail, after) = rest.split_once('\n').unwrap_or((rest, ""));
        if kept[line_start..].trim().is_empty() && tail.trim().is_empty() {
            kept.truncate(line_start);
            rest = after;
        }
    }
    kept.push_str(rest);
    kept
}

#[cfg(test)]
mod tests;
