//! What a line of an answer copies as, beyond the text it draws.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_copy.rs` (`literal_selection` and the
//! plain-text path behind it) at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for
//! Miso: a list marker is part of a line's source, so the annotation says how long it is; a
//! selection inside a quote keeps its markers; every line of code takes its own prefix. Tables are
//! rebuilt by `table` and inline styles by `rebuild`. Task lists and images are left out.

mod rebuild;
mod table;

pub(crate) use rebuild::{Marks, Runs, push_run};
use std::ops::Range;
use std::sync::Arc;
pub(crate) use table::{CellText, Fragment, TableLine, delimiter_row};

/// A logical line's copy annotation, in bytes of its source, which no wrap changes.
pub(crate) enum CopyLine {
    /// A line that is drawn and not copied: the blank between list items, and the hint under a
    /// queued message.
    Spacer,
    Text(LineCopy),
    Table(TableLine),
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
    /// `prefix` without a marker, for the lines that follow this one.
    pub(crate) continuation: String,
    pub(crate) kind: LineKind,
    /// The inline styles of the source.
    pub(crate) runs: Runs,
    /// It ends in a line break, not only where the source wraps.
    pub(crate) hard_break: bool,
}

/// What a line's source is.
#[derive(Default)]
pub(crate) enum LineKind {
    #[default]
    Prose,
    /// With the bytes of its `#`s and their space, behind the marker.
    Heading(usize),
    Rule,
    /// A line of a code block, with its language. The lines of one block share it.
    Code(Arc<str>),
}

impl LineCopy {
    /// The language of the code block it is a line of.
    fn code(&self) -> Option<&Arc<str>> {
        match &self.kind {
            LineKind::Code(language) => Some(language),
            _ => None,
        }
    }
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

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Plain,
    Markdown,
}

/// The words of the selected lines as they are drawn, behind their list and quote markers, and
/// the selected cells of each table as [`table`] copies them. A selection of code alone, or within one
/// piece of inline code, is only what it holds.
pub(crate) fn plain_text(lines: &[SelectedLine<'_>]) -> String {
    if let [line] = lines
        && line.is_inline_code()
    {
        return line.source[line.range.clone()].to_string();
    }
    walk(lines, Format::Plain).unwrap_or_default()
}

/// The selection as Markdown that formats what it holds as it was drawn. `None` when there is
/// nothing to format: code alone, lines that draw as typed alone, or one table cell.
pub(crate) fn markdown(lines: &[SelectedLine<'_>]) -> Option<String> {
    if !marked(lines) || matches!(lines, [line] if line.is_inline_code()) {
        return None;
    }
    walk(lines, Format::Markdown)
}

/// Whether the selection holds words of anything but code and lines that copy as drawn.
fn marked(lines: &[SelectedLine<'_>]) -> bool {
    lines.iter().any(|line| {
        line.prefixes()
            .is_some_and(|copy| copy.code().is_none() && !line.body().1.is_empty())
    })
}

/// `None` for Markdown of a selection that is one table cell.
fn walk(lines: &[SelectedLine<'_>], format: Format) -> Option<String> {
    let marked = marked(lines);
    let mut out = String::new();
    // The fewest spaces in front of a marker so far, which every prefix loses.
    let mut indentation: Option<usize> = None;
    let mut lines = lines
        .iter()
        .filter(|line| !matches!(line.copy, Some(CopyLine::Spacer)))
        .peekable();
    let mut first = true;
    // The line before ends in a line break that was selected.
    let mut broken = false;
    while let Some(line) = lines.next() {
        let after_break = std::mem::take(&mut broken);
        if let Some(CopyLine::Table(table)) = line.copy {
            let mut group = vec![line];
            while let Some(next) = lines.next_if(|next| {
                matches!(next.copy, Some(CopyLine::Table(other))
                    if Arc::ptr_eq(&table.alignments, &other.alignments))
            }) {
                group.push(next);
            }
            let markdown = format == Format::Markdown;
            let Some(copied) = table::copied(table, &group, markdown) else {
                continue;
            };
            let entire = first && lines.peek().is_none();
            let (body, is_table) = match copied {
                table::TableCopy::Cell(text) if entire => {
                    return (format == Format::Plain).then_some(text);
                }
                table::TableCopy::Cell(text) => (text, false),
                table::TableCopy::Table(rows) => (rows, true),
            };
            out.extend(std::iter::repeat_n('\n', line.newlines));
            let more = group.len() > 1 || lines.peek().is_some();
            let copy = &table.prefixes;
            let prefix = if indentation.is_none() && more {
                &copy.item_prefix
            } else {
                &copy.prefix
            };
            let spaces = leading_spaces(prefix);
            let fewest = indentation.map_or(spaces, |fewest| fewest.min(spaces));
            indentation = Some(fewest);
            let continuation = dedent(&copy.continuation, fewest);
            for (index, row) in body.lines().enumerate() {
                if index == 0 {
                    out.push_str(&dedent(prefix, fewest));
                } else {
                    out.push('\n');
                    out.push_str(&continuation);
                }
                out.push_str(row);
            }
            // A line straight after a pipe table would be read as one of its rows, unless a list
            // marker starts it.
            if is_table
                && lines.peek().is_some_and(|next| {
                    let marked = next.prefixes().is_some_and(|copy| copy.marker > 0);
                    next.newlines == 1 && !marked && !next.body().1.is_empty()
                })
            {
                out.push('\n');
                out.push_str(continuation.trim_end());
            }
            first = false;
            continue;
        }
        if after_break && line.newlines == 1 {
            out.push_str("  ");
        }
        out.extend(std::iter::repeat_n('\n', line.newlines));
        let (body, range) = line.body();
        // What goes in front of the line's words.
        let mut lead = String::new();
        if let Some(copy) = line.prefixes()
            && marked
        {
            let more = lines.peek().is_some();
            // A selection that starts in a later paragraph of an item still names the item.
            let prefix = if indentation.is_none() && !range.is_empty() && more {
                &copy.item_prefix
            } else {
                &copy.prefix
            };
            // A marker alone on its line also sets how far the lines under it are indented.
            let alone = format == Format::Markdown && body.is_empty() && copy.marker > 0;
            if !range.is_empty() || alone {
                let spaces = leading_spaces(prefix);
                indentation = Some(indentation.map_or(spaces, |fewest| fewest.min(spaces)));
            }
            let prefix = dedent(prefix, indentation.unwrap_or_default());
            // A marker that opens a fence keeps its space.
            let fenced = format == Format::Markdown && copy.code().is_some();
            if body.is_empty() {
                lead = if fenced {
                    prefix
                } else {
                    prefix.trim_end().to_string()
                };
            } else if !range.is_empty() && (range.start == 0 || first && more) {
                lead = prefix;
            }
        }
        first = false;
        // A nested `-` straight under a line of words would underline it into a heading.
        if format == Format::Markdown
            && body.is_empty()
            && line.newlines == 1
            && lead.starts_with(' ')
            && lead.ends_with('-')
            && !out
                .trim_end_matches('\n')
                .rsplit('\n')
                .next()
                .is_some_and(bare_markers)
        {
            out.push('\n');
        }
        if format == Format::Plain {
            out.push_str(&lead);
            out.push_str(&body[range]);
            continue;
        }
        match line.copy {
            // Code, and what is drawn as typed, stays literal in a fence.
            Some(CopyLine::Text(
                copy @ LineCopy {
                    kind: LineKind::Code(language),
                    ..
                },
            )) => {
                let mut code = vec![&body[range]];
                while let Some(next) = lines.next_if(|next| {
                    let next = next.prefixes().and_then(LineCopy::code);
                    next.is_some_and(|next| Arc::ptr_eq(language, next))
                }) {
                    code.push(&next.body().0[next.body().1]);
                }
                let continuation = if lead.is_empty() {
                    String::new()
                } else {
                    dedent(&copy.continuation, indentation.unwrap_or_default())
                };
                push_fence(&mut out, &lead, &continuation, language, &code.join("\n"));
            }
            None if !body.is_empty() => {
                let mut text = body[range].to_string();
                while let Some(next) = lines.next_if(|next| next.copy.is_none()) {
                    text.extend(std::iter::repeat_n('\n', next.newlines));
                    text.push_str(&next.source[next.range.clone()]);
                }
                let code = text.trim_end_matches('\n');
                push_fence(&mut out, "", "", "", code);
                out.push_str(&text[code.len()..]);
            }
            Some(CopyLine::Text(copy)) => {
                out.push_str(&lead);
                broken = copy.hard_break && range.end == body.len();
                if matches!(copy.kind, LineKind::Rule) && range == (0..body.len()) {
                    out.push_str("***");
                    continue;
                }
                let start = copy.marker + range.start;
                let end = copy.marker + range.end;
                // A heading's `#`s are markup, and stay as they are.
                let heading = match copy.kind {
                    LineKind::Heading(bytes) => bytes,
                    _ => 0,
                };
                let words = (copy.marker + heading).clamp(start, end);
                out.push_str(&line.source[start..words]);
                let inline = rebuild::inline(line.source, &copy.runs, words..end, false);
                if words == start {
                    rebuild::push_prose(&mut out, &inline);
                } else {
                    out.push_str(&inline);
                }
            }
            _ => out.push_str(&lead),
        }
    }
    Some(out)
}

/// Whether a copied line has no words, only markers.
fn bare_markers(line: &str) -> bool {
    line.split_whitespace()
        .all(|word| matches!(word, "-" | ">"))
}

/// A fenced block of `code` behind `lead`, its other lines behind `continuation`.
fn push_fence(out: &mut String, lead: &str, continuation: &str, language: &str, code: &str) {
    if code.is_empty() {
        out.push_str(lead.trim_end());
        return;
    }
    let fence = rebuild::fence(code, 3);
    out.push_str(lead);
    out.push_str(&fence);
    out.push_str(language);
    for row in code.split('\n').chain([fence.as_str()]) {
        out.push('\n');
        out.push_str(continuation);
        out.push_str(row);
    }
}

impl<'a> SelectedLine<'a> {
    /// The line's own text, without what is in front of it, and the selected part of that.
    fn body(&self) -> (&'a str, Range<usize>) {
        let marker = self.prefixes().map_or(0, |copy| copy.marker);
        let range = self.range.start.saturating_sub(marker)..self.range.end.saturating_sub(marker);
        (&self.source[marker..], range)
    }

    /// What is around the line; `None` for one that copies as it is drawn.
    fn prefixes(&self) -> Option<&'a LineCopy> {
        match self.copy? {
            CopyLine::Spacer => None,
            CopyLine::Text(copy) => Some(copy),
            CopyLine::Table(table) => Some(&table.prefixes),
        }
    }

    fn is_inline_code(&self) -> bool {
        let Some(CopyLine::Text(copy)) = self.copy else {
            return false;
        };
        let Range { start, end } = self.range;
        start < end
            && copy
                .runs
                .iter()
                .any(|(run, marks)| marks.code && run.start <= start && end <= run.end)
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

/// Gives `copy` what a range of the drawn words of `lines`, a newline between each two, selects.
#[cfg(test)]
pub(crate) fn with_selected<T>(
    lines: &[crate::projection::LogicalLine],
    range: Range<usize>,
    copy: impl FnOnce(&[SelectedLine<'_>]) -> T,
) -> T {
    let sources: Vec<_> = lines.iter().map(|line| line.source()).collect();
    let mut selected = Vec::new();
    let mut start = 0;
    for (line, source) in lines.iter().zip(&sources) {
        let end = start + source.len();
        if end >= range.start && start <= range.end {
            selected.push(SelectedLine {
                newlines: usize::from(!selected.is_empty()),
                source,
                range: range.start.saturating_sub(start)..range.end.min(end) - start,
                copy: line.copy.as_deref(),
            });
        }
        start = end + 1;
    }
    copy(&selected)
}

#[cfg(test)]
mod tests;
