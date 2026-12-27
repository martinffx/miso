//! What a line of an answer copies as, beyond the text it draws.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_copy.rs` (`literal_selection` and the
//! plain-text path behind it) at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for
//! Miso: a list marker is part of a line's source, so the annotation says how long it is; a
//! selection inside a quote keeps its markers; every line of code takes its own prefix. Markdown
//! output, tables, task lists, images and links are left out.

use std::ops::Range;

/// A logical line's copy annotation, in bytes of its source, which no wrap changes.
pub(crate) enum CopyLine {
    /// A blank line drawn between list items, which is not copied.
    Spacer,
    Text(LineCopy),
}

#[derive(Default)]
pub(crate) struct LineCopy {
    /// The bytes of the source in front of the line's own text: a list marker and what is drawn
    /// after it.
    pub(crate) marker: usize,
    /// The markers of the quotes and items around the line, as they are copied.
    pub(crate) prefix: String,
    /// `prefix` with the innermost item's marker, on whichever of its lines.
    pub(crate) item_prefix: String,
    /// A line of a code block.
    pub(crate) code: bool,
    /// Where the source is inline code.
    pub(crate) inline_code: Vec<Range<usize>>,
}

/// A line of a selection.
pub(crate) struct SelectedLine<'a> {
    /// The hard breaks between the line before and this one.
    pub(crate) newlines: usize,
    pub(crate) source: &'a str,
    /// The selected bytes of `source`.
    pub(crate) range: Range<usize>,
    /// `None` for a line that copies as it is drawn.
    pub(crate) copy: Option<&'a CopyLine>,
}

/// The words of the selected lines as they are drawn, behind their list and quote markers. A
/// selection of code alone, or within one piece of inline code, is only what it holds.
pub(crate) fn plain_text(lines: &[SelectedLine<'_>]) -> String {
    if let [line] = lines
        && line.is_inline_code()
    {
        return line.source[line.range.clone()].to_string();
    }
    let marked = lines.iter().any(|line| {
        matches!(line.copy, Some(CopyLine::Text(copy)) if !copy.code && !line.body().1.is_empty())
    });
    let mut out = String::new();
    // The fewest spaces in front of a marker so far, which every prefix loses.
    let mut indentation: Option<usize> = None;
    let mut lines = lines
        .iter()
        .filter(|line| !matches!(line.copy, Some(CopyLine::Spacer)))
        .peekable();
    let mut first = true;
    while let Some(line) = lines.next() {
        out.extend(std::iter::repeat_n('\n', line.newlines));
        let (body, range) = line.body();
        if let Some(CopyLine::Text(copy)) = line.copy
            && marked
        {
            let more = lines.peek().is_some();
            // A selection that starts in a later paragraph of an item still names the item.
            let prefix = if indentation.is_none() && !range.is_empty() && more {
                &copy.item_prefix
            } else {
                &copy.prefix
            };
            if !range.is_empty() {
                let spaces = leading_spaces(prefix);
                indentation = Some(indentation.map_or(spaces, |fewest| fewest.min(spaces)));
            }
            let prefix = dedent(prefix, indentation.unwrap_or_default());
            if body.is_empty() {
                out.push_str(prefix.trim_end());
            } else if !range.is_empty() && (range.start == 0 || first && more) {
                out.push_str(&prefix);
            }
        }
        out.push_str(&body[range]);
        first = false;
    }
    out
}

impl<'a> SelectedLine<'a> {
    /// The line's own text, without what is in front of it, and the selected part of that.
    fn body(&self) -> (&'a str, Range<usize>) {
        let marker = match self.copy {
            Some(CopyLine::Text(copy)) => copy.marker,
            _ => 0,
        };
        let range = self.range.start.saturating_sub(marker)..self.range.end.saturating_sub(marker);
        (&self.source[marker..], range)
    }

    fn is_inline_code(&self) -> bool {
        let Some(CopyLine::Text(copy)) = self.copy else {
            return false;
        };
        let Range { start, end } = self.range;
        start < end
            && copy
                .inline_code
                .iter()
                .any(|code| code.start <= start && end <= code.end)
    }
}

/// The spaces in front of each marker of a prefix.
fn leading_spaces(prefix: &str) -> usize {
    prefix
        .split("> ")
        .map(|part| part.len() - part.trim_start_matches(' ').len())
        .sum()
}

/// `prefix` with `spaces` fewer of them, so that the indent of an item that is not selected goes.
fn dedent(prefix: &str, mut spaces: usize) -> String {
    prefix
        .split_inclusive("> ")
        .map(|part| {
            let removed = spaces.min(part.len() - part.trim_start_matches(' ').len());
            spaces -= removed;
            &part[removed..]
        })
        .collect()
}

#[cfg(test)]
mod tests;
