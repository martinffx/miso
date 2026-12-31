//! Emphasis in a review. Names, globs and paths hold the marks too, so a review draws them, save
//! those of ordinary bold.

use super::Writer;
use pulldown_cmark::{Tag, TagEnd};
use ratatui::style::Style;
use std::ops::Range;

/// The mark a review draws on each side of the element `tag` at `range`, if it draws one.
pub(super) fn kept_mark<'a>(tag: TagEnd, source: &'a str, range: &Range<usize>) -> Option<&'a str> {
    let typed = &source[range.clone()];
    let len = match tag {
        TagEnd::Emphasis => 1,
        TagEnd::Strikethrough if typed.starts_with("~~") => 2,
        TagEnd::Strikethrough => 1,
        TagEnd::Strong if typed.starts_with("__") || may_be_text(source, range) => 2,
        _ => return None,
    };
    Some(&typed[..len])
}

/// Whether the `**` pair at `range` may be part of what is typed, as in a power or a glob.
fn may_be_text(source: &str, range: &Range<usize>) -> bool {
    let touches = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let inner = &source[range.start + 2..range.end - 2];
    touches(source[..range.start].chars().next_back())
        || touches(source[range.end..].chars().next())
        || inner.ends_with('/')
        // Globs joined without a space, as in `**/a,**/b`.
        || (inner.starts_with('/') && source[range.end..].starts_with('/'))
        || inner.starts_with([',', ';', ':', ')', ']', '}', '"', '\''])
}

impl Writer<'_> {
    /// Starts an element that keeps its `mark`, which is drawn as text: nothing is copied for it.
    pub(super) fn start_marked(&mut self, tag: &Tag<'_>, mark: &str) {
        let markdown = &self.theme.markdown;
        self.push_style(match tag {
            Tag::Emphasis => markdown.emphasis,
            Tag::Strong => markdown.strong,
            // A single tilde is as likely a home path as a strike.
            _ if mark == "~" => Style::default(),
            _ => markdown.strikethrough,
        });
        self.text(mark, self.style());
    }
}
