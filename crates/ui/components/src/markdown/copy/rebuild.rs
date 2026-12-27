//! Markdown for the selected part of a line: its inline styles rebuilt around the selected words,
//! and everything else escaped so that it stays literal.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown_copy.rs` (`CopyLine::render`,
//! `append_inline`, `escape` and `fence`) at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: the styles of a run are fields rather than a sorted list, a link's drawn
//! address is left out beside its label, and `:` is escaped where it starts a line.

use std::ops::Range;
use std::sync::Arc;

/// The inline styles of a piece of a line.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Marks {
    /// The web address it links to.
    pub(crate) link: Option<Arc<str>>,
    /// The web address it spells out after a link's label.
    pub(crate) destination: Option<Arc<str>>,
    pub(crate) strong: bool,
    pub(crate) emphasis: bool,
    pub(crate) strikethrough: bool,
    pub(crate) code: bool,
}

/// The marked pieces of a text, by their bytes of it, in order and apart.
pub(crate) type Runs = Vec<(Range<usize>, Marks)>;

pub(crate) fn push_run(runs: &mut Runs, range: Range<usize>, marks: &Marks) {
    if range.is_empty() || *marks == Marks::default() {
        return;
    }
    match runs.last_mut() {
        Some((last, of)) if last.end == range.start && of == marks => last.end = range.end,
        _ => runs.push((range, marks.clone())),
    }
}

/// The styles, outermost first. Code is last, and holds its text as it is.
#[derive(Clone, Copy)]
enum Layer {
    Link,
    Strong,
    Emphasis,
    Strikethrough,
    Code,
}

const LAYERS: [Layer; 5] = [
    Layer::Link,
    Layer::Strong,
    Layer::Emphasis,
    Layer::Strikethrough,
    Layer::Code,
];

impl Layer {
    fn same(self, a: &Marks, b: &Marks) -> bool {
        match self {
            Self::Link => a.link == b.link,
            Self::Strong => a.strong == b.strong,
            Self::Emphasis => a.emphasis == b.emphasis,
            Self::Strikethrough => a.strikethrough == b.strikethrough,
            Self::Code => a.code == b.code,
        }
    }
}

/// The Markdown for `range` of `text`, whose marked pieces `runs` has. `cell` says that it is in a
/// table.
pub(super) fn inline(text: &str, runs: &Runs, range: Range<usize>, cell: bool) -> String {
    let unmarked = Marks::default();
    let mut segments = Vec::new();
    let mut at = range.start;
    let first = runs.partition_point(|(run, _)| run.end <= range.start);
    for (run, marks) in &runs[first..] {
        if run.start >= range.end {
            break;
        }
        let start = run.start.max(at);
        let end = run.end.min(range.end);
        if at < start {
            segments.push((at..start, &unmarked));
        }
        segments.push((start..end, marks));
        at = end;
    }
    if at < range.end {
        segments.push((at..range.end, &unmarked));
    }
    // An address drawn after its label is part of the link, unless it alone is selected.
    let linked: Vec<_> = segments
        .iter()
        .filter_map(|(_, marks)| marks.link.as_ref())
        .collect();
    segments.retain(|(_, marks)| {
        let destination = marks.destination.as_ref();
        destination.is_none_or(|url| !linked.contains(&url))
    });
    let mut out = String::new();
    render(&mut out, text, &segments, &LAYERS, cell);
    out
}

fn render(
    out: &mut String,
    text: &str,
    segments: &[(Range<usize>, &Marks)],
    layers: &[Layer],
    cell: bool,
) {
    let words = || -> String {
        segments
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect()
    };
    let Some((&layer, inner)) = layers.split_first() else {
        return append_inline(out, &escape(&words()));
    };
    for group in segments.chunk_by(|(_, a), (_, b)| layer.same(a, b)) {
        let marks = group[0].1;
        let delimiter = match layer {
            Layer::Link if marks.link.is_some() => "",
            Layer::Strong if marks.strong => "**",
            Layer::Emphasis if marks.emphasis => "_",
            Layer::Strikethrough if marks.strikethrough => "~~",
            Layer::Code if marks.code => {
                let code: String = group
                    .iter()
                    .map(|(range, _)| &text[range.clone()])
                    .collect();
                append_inline(out, &code_span(&code, cell));
                continue;
            }
            _ => {
                render(out, text, group, inner, cell);
                continue;
            }
        };
        let mut body = String::new();
        render(&mut body, text, group, inner, cell);
        let trimmed = body.trim();
        if trimmed.is_empty() {
            out.push_str(&body);
            continue;
        }
        out.push_str(&body[..body.len() - body.trim_start().len()]);
        match &marks.link {
            Some(url) if delimiter.is_empty() => {
                let url = url
                    .replace('\\', "\\\\")
                    .replace('&', "&amp;")
                    .replace('<', "%3C")
                    .replace('>', "%3E")
                    .replace('|', "%7C");
                append_inline(out, &format!("[{trimmed}](<{url}>)"));
            }
            _ => append_inline(out, &format!("{delimiter}{trimmed}{delimiter}")),
        }
        out.push_str(&body[body.trim_end().len()..]);
    }
}

fn code_span(code: &str, cell: bool) -> String {
    let code = if cell {
        code.replace('|', "\\|")
    } else {
        code.to_string()
    };
    let fence = fence(&code, 1);
    let padded = (code.starts_with(['`', ' ']) || code.ends_with(['`', ' ']))
        && !code.chars().all(|ch| ch == ' ');
    let padding = if padded { " " } else { "" };
    format!("{fence}{padding}{code}{padding}{fence}")
}

/// A run of backticks longer than any in `text`, and at least `minimum` long.
pub(super) fn fence(text: &str, minimum: usize) -> String {
    let longest = text.split(|ch| ch != '`').map(str::len).max();
    "`".repeat(longest.map_or(minimum, |length| (length + 1).max(minimum)))
}

// Entity decoding and omitted link wrappers can turn a delimiter's punctuation neighbor into
// a word character. Protect that boundary without changing the selected text or adding spacing.
fn append_inline(out: &mut String, text: &str) {
    let word = |ch: char| !ch.is_whitespace() && !ch.is_ascii_punctuation();
    let left = text.starts_with('_')
        || text.starts_with(['*', '~'])
            && text
                .chars()
                .next()
                .and_then(|delimiter| text.trim_start_matches(delimiter).chars().next())
                .is_some_and(|ch| !ch.is_alphanumeric());
    if left && let Some(ch) = out.chars().last().filter(|ch| word(*ch)) {
        out.pop();
        out.push_str(&format!("&#{};", u32::from(ch)));
    }
    let right = out.ends_with('_')
        || out.ends_with(['*', '~'])
            && out
                .chars()
                .next_back()
                .and_then(|delimiter| out.trim_end_matches(delimiter).chars().next_back())
                .is_some_and(|ch| !ch.is_alphanumeric());
    if right && let Some(ch) = text.chars().next().filter(|ch| word(*ch)) {
        out.push_str(&format!("&#{};", u32::from(ch)));
        out.push_str(&text[ch.len_utf8()..]);
    } else {
        out.push_str(text);
    }
}

/// `text` with what could be markup escaped, as it starts a line.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::new();
    let mut whitespace_prefix = true;
    let mut numeric_prefix = false;
    let mut number_has_trailing_space = false;
    for ch in text.chars() {
        let block_marker =
            "=-+:".contains(ch) && whitespace_prefix || matches!(ch, '.' | ')') && numeric_prefix;
        if "\\`*_[]<>~#|&!".contains(ch) || block_marker {
            out.push('\\');
        }
        out.push(ch);
        if ch.is_whitespace() {
            number_has_trailing_space |= numeric_prefix;
        } else {
            numeric_prefix = ch.is_ascii_digit()
                && (whitespace_prefix || numeric_prefix && !number_has_trailing_space);
            whitespace_prefix = false;
        }
    }
    out
}

/// Adds escaped prose without allowing its leading whitespace to become code indentation.
pub(super) fn push_prose(out: &mut String, text: &str) {
    let body = text.trim_start_matches([' ', '\t']);
    for ch in text[..text.len() - body.len()].chars() {
        out.push_str(if ch == '\t' { "&#9;" } else { "&#32;" });
    }
    out.push_str(body);
}

#[cfg(test)]
mod tests;
