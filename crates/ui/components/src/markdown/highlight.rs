//! Code to coloured spans, and the cache that keeps them while an answer streams.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/render/highlight.rs` and
//! `render/highlight_streaming.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: the theme is an argument, not a global, and one cache holds the parser state
//! of every block of a turn, found again by its language and text. A line too costly to parse is
//! parsed in part instead of leaving its block plain, and a block may hold 64 KB, not 512 KB.
//! Theme choice, custom themes, diff colours and shell commands are left out.

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use std::sync::LazyLock;
use syntect::highlighting::{self, FontStyle, HighlightIterator, HighlightState, Highlighter};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

const MAX_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 10_000;
// Some grammars take the square of a line's length, so not every line is parsed to its end. What
// is parsed depends on the line alone, so a streamed block is coloured as a fresh one.
/// The most parsed of the open line, which is parsed again on each update.
///
/// shortcut: the rest of a longer one has one colour until it ends, resume the parser inside a line
/// when a grammar library can.
const MAX_OPEN: usize = 120;
/// The longest line that is parsed to its end once it has ended.
///
/// shortcut: a longer one that opens a string, brace or comment can leave wrong colours below it,
/// and the last line of an unclosed fence never ends; raise when parsing gets cheaper.
const MAX_LINE: usize = 512;
/// The most like characters in a row, all letters and digits being alike, of a line parsed to its
/// end: parsing costs the square of a run's length.
///
/// shortcut: a line with a longer run is treated as one past `MAX_LINE`, and runs of one non-ASCII
/// character go unseen; count characters if such a line stalls a frame.
const MAX_RUN: usize = 64;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

type Spans = Vec<Span<'static>>;

/// The highlighted code blocks of one turn, under one syntax theme: whoever keeps it drops it when
/// the theme changes.
#[derive(Default)]
pub(crate) struct HighlightCache {
    /// From before the last sweep.
    kept: Vec<Block>,
    /// Asked for since.
    used: Vec<Block>,
}

/// The lines of a block that can no longer change, coloured, and the parser as they left it.
struct Block {
    syntax: &'static SyntaxReference,
    /// Whole lines only.
    source: String,
    /// One for each line of `source`.
    lines: Vec<Spans>,
    state: State,
}

/// Where the highlighter stands after a line.
#[derive(Clone)]
struct State {
    highlight: HighlightState,
    parse: ParseState,
}

impl HighlightCache {
    /// The spans of each line of `code`, whose fence says `info`, or `None` to draw it plain.
    pub(crate) fn highlight(
        &mut self,
        code: &str,
        info: &str,
        theme: EmbeddedThemeName,
    ) -> Option<Vec<Spans>> {
        let syntax = syntax_for(info)?;
        if code.len() > MAX_BYTES || code.lines().count() > MAX_LINES {
            return None;
        }
        let highlighter = Highlighter::new(THEMES.get(theme));
        // The open line may still grow, so the parser must see it again later.
        let (settled, open) = code.split_at(code.rfind('\n').map_or(0, |at| at + 1));
        let same = |block: &Block| std::ptr::eq(block.syntax, syntax) && block.source == settled;
        let at = match self.used.iter().position(same) {
            Some(at) => at,
            None => {
                let block = self.extend(syntax, settled, &highlighter)?;
                self.used.push(block);
                self.used.len() - 1
            }
        };
        let block = &self.used[at];
        let mut lines = block.lines.clone();
        if !open.is_empty() {
            block.state.clone().append(&highlighter, &mut lines, open)?;
        }
        Some(lines)
    }

    /// The block for `source`, built on the longest kept one that it begins with.
    fn extend(
        &mut self,
        syntax: &'static SyntaxReference,
        source: &str,
        highlighter: &Highlighter<'_>,
    ) -> Option<Block> {
        let longest = self
            .kept
            .iter()
            .enumerate()
            .filter(|(_, block)| {
                std::ptr::eq(block.syntax, syntax) && source.starts_with(&block.source)
            })
            .max_by_key(|(_, block)| block.source.len())
            .map(|(at, _)| at);
        let mut block = match longest {
            Some(at) => self.kept.swap_remove(at),
            None => Block {
                syntax,
                source: String::new(),
                lines: Vec::new(),
                state: State {
                    highlight: HighlightState::new(highlighter, ScopeStack::new()),
                    parse: ParseState::new(syntax),
                },
            },
        };
        let appended = &source[block.source.len()..];
        if !appended.is_empty() {
            block
                .state
                .append(highlighter, &mut block.lines, appended)?;
            block.source.push_str(appended);
        }
        Some(block)
    }

    /// Drops the blocks that nothing asked for since the last sweep.
    pub(crate) fn sweep(&mut self) {
        self.kept = std::mem::take(&mut self.used);
    }
}

/// The grammar of the first word of a fence's info, such as `rust,ignore` or `js title=x`.
fn syntax_for(info: &str) -> Option<&'static SyntaxReference> {
    let language = info
        .split([',', ' ', '\t'])
        .next()
        .filter(|l| !l.is_empty())?;
    // Names that two-face does not resolve on its own.
    let token = match language.to_ascii_lowercase().as_str() {
        "csharp" | "c-sharp" => "c#",
        "cu" | "cuh" | "cppm" | "cxxm" | "ixx" => "cpp",
        "golang" => "go",
        "python3" => "python",
        "shell" => "bash",
        _ => language,
    };
    SYNTAXES
        .find_syntax_by_token(token)
        .or_else(|| SYNTAXES.find_syntax_by_name(token))
        .or_else(|| {
            let mut syntaxes = SYNTAXES.syntaxes().iter();
            syntaxes.find(|syntax| syntax.name.eq_ignore_ascii_case(token))
        })
}

/// How many bytes of `line` to parse: all of it, or what fits `MAX_OPEN`, up to a space if it can.
fn parsed(line: &str) -> usize {
    let kind = |byte: &u8| match byte {
        b'_' | b'$' => b'a',
        byte if byte.is_ascii_alphanumeric() => b'a',
        &byte => byte,
    };
    let start = line.as_bytes()[..line.len().min(MAX_LINE)].trim_ascii_start();
    let cheap = start
        .chunk_by(|a, b| kind(a) == kind(b))
        .all(|run| run.len() <= MAX_RUN);
    let max = if line.ends_with('\n') && cheap {
        MAX_LINE
    } else {
        MAX_OPEN
    };
    if line.trim_end_matches(['\n', '\r']).len() <= max {
        return line.len();
    }
    let fits = line.floor_char_boundary(max);
    line[..fits].rfind(' ').map_or(fits, |space| space + 1)
}

impl State {
    /// Colours `text`, which starts a line, onto `lines`. A line that is not parsed to its end has
    /// the rest in its last colour, and leaves the parser as it found it.
    fn append(
        &mut self,
        highlighter: &Highlighter<'_>,
        lines: &mut Vec<Spans>,
        text: &str,
    ) -> Option<()> {
        for line in LinesWithEndings::from(text) {
            let (head, tail) = line.split_at(parsed(line));
            let began = (!tail.is_empty()).then(|| self.clone());
            let mut spans = self.spans(highlighter, head)?;
            if let Some(began) = began {
                let mut last = spans.pop().unwrap_or_default();
                let rest = tail.trim_end_matches(['\n', '\r']);
                last.content.to_mut().push_str(rest);
                spans.push(last);
                *self = began;
            }
            lines.push(spans);
        }
        Some(())
    }

    fn spans(&mut self, highlighter: &Highlighter<'_>, text: &str) -> Option<Spans> {
        let ops = self.parse.parse_line(text, &SYNTAXES).ok()?;
        let spans = HighlightIterator::new(&mut self.highlight, &ops, text, highlighter)
            .filter_map(|(style, text)| span(text, convert(style)))
            .collect();
        Some(spans)
    }
}

/// `text` without its line ending, unless that leaves nothing.
fn span(text: &str, style: Style) -> Option<Span<'static>> {
    let text = text.trim_end_matches(['\n', '\r']);
    (!text.is_empty()).then(|| Span::styled(text.to_string(), style))
}

/// The foreground and weight of `style`. The theme's background would cover the terminal's, and
/// its italics and underlines draw badly in one.
fn convert(style: highlighting::Style) -> Style {
    let converted = Style {
        fg: color(style.foreground),
        ..Style::default()
    };
    if style.font_style.contains(FontStyle::BOLD) {
        converted.bold()
    } else {
        converted
    }
}

/// The `ansi` theme says in the alpha what a colour means: 0 is the palette index in `r`, 1 the
/// terminal's own foreground.
fn color(color: highlighting::Color) -> Option<Color> {
    match color.a {
        0 => Some(match color.r {
            0 => Color::Black,
            1 => Color::Red,
            2 => Color::Green,
            3 => Color::Yellow,
            4 => Color::Blue,
            5 => Color::Magenta,
            6 => Color::Cyan,
            7 => Color::Gray,
            index => Color::Indexed(index),
        }),
        1 => None,
        _ => Some(Color::Rgb(color.r, color.g, color.b)),
    }
}

#[cfg(test)]
mod tests;
