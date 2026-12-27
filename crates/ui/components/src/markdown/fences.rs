//! Unwraps the `markdown` fences that hold a table, which models often send as if it were code.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/markdown.rs` and `table_detect.rs` at commit
//! 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: the two are joined, and copy
//! sources are left out.

use std::borrow::Cow;

/// `source` without the fences of its `md` and `markdown` blocks that hold a table. A fence that
/// is still open stays, as does everything inside another language's.
pub(super) fn unwrap_tables(source: &str) -> Cow<'_, str> {
    if !source.contains("```") && !source.contains("~~~") {
        return Cow::Borrowed(source);
    }
    let mut kept = String::with_capacity(source.len());
    // The open fence, with where a markdown one's opening line starts in `source`.
    let mut open: Option<(Fence, Option<usize>)> = None;
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let start = at;
        at += line.len();
        match open {
            None => {
                open = Fence::open(line).map(|fence| (fence, fence.markdown.then_some(start)));
                if !matches!(open, Some((_, Some(_)))) {
                    kept.push_str(line);
                }
            }
            Some((fence, held)) if fence.closes(line) => {
                open = None;
                let Some(from) = held else {
                    kept.push_str(line);
                    continue;
                };
                let block = &source[from..start];
                let body = block.find('\n').map_or("", |end| &block[end + 1..]);
                if holds_table(body, fence.quoted) {
                    kept.push_str(body);
                } else {
                    kept.push_str(&source[from..at]);
                }
            }
            Some((_, None)) => kept.push_str(line),
            Some((_, Some(_))) => {}
        }
    }
    if let Some((_, Some(from))) = open {
        kept.push_str(&source[from..]);
    }
    Cow::Owned(kept)
}

#[derive(Clone, Copy)]
struct Fence {
    marker: char,
    len: usize,
    quoted: bool,
    markdown: bool,
}

impl Fence {
    fn open(line: &str) -> Option<Self> {
        let line = unindented(line)?;
        let text = unquoted(line);
        let (marker, len) = run(text)?;
        let info = text[len..].split_whitespace().next().unwrap_or_default();
        Some(Self {
            marker,
            len,
            quoted: line.starts_with('>'),
            markdown: info.eq_ignore_ascii_case("md") || info.eq_ignore_ascii_case("markdown"),
        })
    }

    fn closes(self, line: &str) -> bool {
        let Some(line) = unindented(line) else {
            return false;
        };
        if self.quoted && !line.starts_with('>') {
            return false;
        }
        let text = if self.quoted { unquoted(line) } else { line };
        run(text).is_some_and(|(marker, len)| {
            marker == self.marker && len >= self.len && text[len..].trim().is_empty()
        })
    }
}

/// The backticks or tildes, three or more, that `text` begins with.
fn run(text: &str) -> Option<(char, usize)> {
    let marker = text.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = text.len() - text.trim_start_matches(marker).len();
    (len >= 3).then_some((marker, len))
}

/// A fence allows up to three spaces in front of it.
fn unindented(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches(' ');
    (line.len() - trimmed.len() < 4 && !trimmed.starts_with('\t')).then_some(trimmed)
}

/// `line` without its quote markers.
fn unquoted(line: &str) -> &str {
    let mut rest = line.trim_start();
    while let Some(inner) = rest.strip_prefix('>') {
        rest = inner.trim_start();
    }
    rest
}

/// Whether a header line has a delimiter row right under it.
fn holds_table(body: &str, quoted: bool) -> bool {
    let mut header = false;
    body.lines().any(|line| {
        let line = if quoted { unquoted(line) } else { line }.trim();
        let segments = segments(line);
        let delimits = segments
            .as_ref()
            .is_some_and(|all| all.iter().all(|s| delimiter(s)));
        if header && delimits {
            return true;
        }
        header = !delimits && segments.is_some_and(|all| all.iter().any(|s| !s.is_empty()));
        false
    })
}

/// The cells of a line that could be a table's: split at unescaped pipes, inside any outer ones.
fn segments(line: &str) -> Option<Vec<&str>> {
    let outer = line.starts_with('|') || line.ends_with('|');
    let content = line.strip_prefix('|').unwrap_or(line);
    let content = content.strip_suffix('|').unwrap_or(content);
    let mut segments = Vec::new();
    let mut escaped = false;
    let mut start = 0;
    for (at, c) in content.char_indices() {
        if c == '|' && !escaped {
            segments.push(content[start..at].trim());
            start = at + 1;
        }
        escaped = c == '\\' && !escaped;
    }
    segments.push(content[start..].trim());
    (!line.is_empty() && (outer || segments.len() > 1)).then_some(segments)
}

/// Whether a cell is `---`, with or without its alignment colons.
fn delimiter(segment: &str) -> bool {
    let dashes = segment.strip_prefix(':').unwrap_or(segment);
    let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
    dashes.len() >= 3 && dashes.bytes().all(|b| b == b'-')
}
