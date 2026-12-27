//! Markdown answers as logical lines. Pure: no IO.

pub(crate) mod highlight;
mod inline;
mod writer;

pub(crate) use highlight::HighlightCache;
pub(crate) use inline::inline;

use crate::projection::LogicalLine;
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use pulldown_cmark::{Options, Parser, TextMergeStream};
use writer::Writer;

/// The lines that draw `source`, the answer gutter on the first. `source` is untrusted. `code` keeps
/// the colours of its code blocks.
pub(crate) fn render(source: &str, theme: &UiTheme, code: &mut HighlightCache) -> Vec<LogicalLine> {
    let source = sanitize_terminal_text(source);
    let parser = Parser::new_ext(&source, Options::ENABLE_STRIKETHROUGH);
    // Decoded pieces join, so that an escape sequence an entity spells is stripped whole.
    Writer::new(theme, code).run(TextMergeStream::new(parser))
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
