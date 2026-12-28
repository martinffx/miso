//! Markdown answers as logical lines. Pure: no IO.

pub(crate) mod copy;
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
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};
use std::borrow::Cow;
use std::collections::HashSet;
use writer::Writer;

const OPTIONS: Options = Options::ENABLE_STRIKETHROUGH.union(Options::ENABLE_TABLES);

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
    Writer::new(theme, width, code).run(&source)
}

/// Whether a code block is to be drawn as Markdown: a closed `markdown` fence that holds a table,
/// which models often send as if it were code. `block` is what it spans in the source.
fn is_table_fence(info: &str, text: &str, block: &str) -> bool {
    let language = highlight::language(info);
    let markdown = ["md", "markdown"]
        .iter()
        .any(|name| language.eq_ignore_ascii_case(name));
    // A closed block spans its two fences and its text; an open one has no closing fence.
    markdown
        && block.lines().count() == text.lines().count() + 2
        && Parser::new_ext(text, OPTIONS).any(|event| matches!(event, Event::Start(Tag::Table(_))))
}

/// `source` with the `[` of each link definition that no link or image uses escaped, so that it
/// draws as typed instead of vanishing. What is used is read from the source as typed, since
/// escaping can make a repeat read as a link. The parser knows only the first definition of a
/// label, so a repeat shows up in the next pass; after the last pass, the repeats left stay hidden
/// and a line that refers to one draws as a link.
fn show_unused_definitions(mut source: Cow<'_, str>) -> Cow<'_, str> {
    if !source.contains("]:") {
        return source;
    }
    let parser = Parser::new_ext(&source, OPTIONS);
    if parser.reference_definitions().iter().next().is_none() {
        return source;
    }
    let used: HashSet<String> = parser
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            // A line such as `[INFO]: two words` is no definition, so it reads as a link that
            // uses one. It is meant as typed.
            Event::Start(Tag::Link {
                link_type: LinkType::Shortcut,
                ..
            }) if source[range.end..].starts_with(':') && starts_line(&source[..range.start]) => {
                None
            }
            Event::Start(Tag::Link { id, .. } | Tag::Image { id, .. }) => Some(id.into_string()),
            _ => None,
        })
        .collect();
    for _ in 0..DEFINITION_PASSES {
        let parser = Parser::new_ext(&source, OPTIONS);
        let definitions = parser.reference_definitions();
        // Where the used definitions start.
        let used_starts: HashSet<usize> = used
            .iter()
            .filter_map(|label| definitions.get(label))
            .map(|definition| definition.span.start)
            .collect();
        let definitions = definitions.iter();
        let starts: Vec<usize> = definitions.map(|(_, def)| def.span.start).collect();
        if starts.len() == used_starts.len() {
            break;
        }
        let mut edits: Vec<(usize, String)> = Vec::with_capacity(starts.len());
        for start in starts {
            if !used_starts.contains(&start) {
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

/// Whether only quote markers, list markers and spaces are on the last line of `before`.
fn starts_line(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default();
    line.split_whitespace().all(|word| {
        let word = word.trim_start_matches('>');
        let number = word.strip_suffix(['.', ')']);
        matches!(word, "" | "-" | "*" | "+")
            || number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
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
