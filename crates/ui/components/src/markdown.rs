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
use pulldown_cmark::{Options, Parser, TextMergeWithOffset};
use writer::Writer;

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
    let events = Parser::new_ext(&source, options).into_offset_iter();
    // Decoded pieces join, so that an escape sequence an entity spells is stripped whole.
    Writer::new(&source, theme, width, code).run(TextMergeWithOffset::new(events))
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
