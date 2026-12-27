//! Code to coloured spans, and the cache that keeps them while an answer streams.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/render/highlight.rs` and
//! `render/highlight_streaming.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: the theme is an argument, not a global, and one cache holds the parser state
//! of every block of a turn, found again by its language and text. A long line is coloured in
//! pieces instead of leaving its block plain (a line comment keeps its colour across them), and a
//! block may hold 64 KB, not 512 KB. Theme choice, custom themes, diff colours and shell commands
//! are left out.

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use std::sync::LazyLock;
use syntect::highlighting::{self, FontStyle, HighlightIterator, HighlightState, Highlighter};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

const MAX_BYTES: usize = 64 * 1024;
const MAX_LINES: usize = 10_000;
/// Some grammars take the square of what they are given, and the open line is coloured again on
/// each update, so a longer line is fed to them in pieces of at most this many bytes.
const MAX_PIECE_BYTES: usize = 120;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);
static LINE_COMMENT: LazyLock<Option<Scope>> = LazyLock::new(|| Scope::new("comment.line").ok());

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

/// The pieces of a block that can no longer change, coloured, and the parser as they left it.
struct Block {
    syntax: &'static SyntaxReference,
    /// Ends after a line, or after a piece of one that has more to come.
    source: String,
    /// One for each line of `source`, the last unfinished if `source` does not end it.
    lines: Vec<Spans>,
    state: State,
}

/// Where the highlighter stands after a piece.
#[derive(Clone)]
struct State {
    highlight: HighlightState,
    parse: ParseState,
    /// The rest of the line is a comment, to draw in this style without parsing it.
    comment: Option<Style>,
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
        // The last piece of an open block may still grow, so the parser must see it again later.
        let last_line = code.rfind('\n').map_or(0, |at| at + 1);
        let growing = pieces(&code[last_line..]).last().map_or(0, str::len);
        let (settled, growing) = code.split_at(code.len() - growing);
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
        if !growing.is_empty() {
            let mut state = block.state.clone();
            state.append(&highlighter, &mut lines, settled, growing)?;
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
                std::ptr::eq(block.syntax, syntax)
                    && source.starts_with(&block.source)
                    && cuts_at(source, block.source.len())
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
                    comment: None,
                },
            },
        };
        let appended = &source[block.source.len()..];
        if !appended.is_empty() {
            block
                .state
                .append(highlighter, &mut block.lines, &block.source, appended)?;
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

/// `code` as the highlighter is fed it: line by line, a long line cut after the last space that
/// fits, or mid-word where there is none. A cut depends on the line alone, never the screen.
fn pieces(code: &str) -> impl Iterator<Item = &str> {
    LinesWithEndings::from(code).flat_map(|mut line| {
        std::iter::from_fn(move || {
            let mut end = line.len();
            if line.trim_end_matches(['\n', '\r']).len() > MAX_PIECE_BYTES {
                let fits = line.floor_char_boundary(MAX_PIECE_BYTES);
                end = line[..fits].rfind(' ').map_or(fits, |space| space + 1);
            }
            let (piece, rest) = line.split_at(end);
            line = rest;
            (!piece.is_empty()).then_some(piece)
        })
    })
}

/// Whether `source` too is cut after `at` bytes, where the kept block that it begins with stops:
/// two lines that begin alike may be cut differently.
fn cuts_at(source: &str, at: usize) -> bool {
    let mut end = source[..at].rfind('\n').map_or(0, |newline| newline + 1);
    end == at
        || pieces(&source[end..]).any(|piece| {
            end += piece.len();
            end == at
        })
}

impl State {
    /// Colours `text`, which follows `before`, onto the lines of `before`.
    fn append(
        &mut self,
        highlighter: &Highlighter<'_>,
        lines: &mut Vec<Spans>,
        before: &str,
        text: &str,
    ) -> Option<()> {
        let mut unfinished = !before.ends_with('\n');
        for piece in pieces(text) {
            let spans = self.spans(highlighter, piece)?;
            match lines.last_mut() {
                Some(line) if unfinished => line.extend(spans),
                _ => lines.push(spans),
            }
            unfinished = !piece.ends_with('\n');
        }
        Some(())
    }

    fn spans(&mut self, highlighter: &Highlighter<'_>, piece: &str) -> Option<Spans> {
        let ends_line = piece.ends_with('\n');
        if let Some(style) = self.comment {
            if ends_line {
                self.comment = None;
            }
            return Some(span(piece, style).into_iter().collect());
        }
        let ops = self.parse.parse_line(piece, &SYNTAXES).ok()?;
        // The grammar takes the end of a cut piece for the end of its line, and closes a line
        // comment there. The state after that is right for the next line, but not for the rest of
        // this one.
        let mut in_comment = false;
        if !ends_line {
            let mut path = self.highlight.path.clone();
            for (_, op) in ops.iter().take_while(|(at, _)| *at < piece.len()) {
                path.apply(op).ok()?;
            }
            in_comment = is_line_comment(&path);
        }
        let spans: Spans = HighlightIterator::new(&mut self.highlight, &ops, piece, highlighter)
            .filter_map(|(style, text)| span(text, convert(style)))
            .collect();
        if in_comment && !is_line_comment(&self.highlight.path) {
            self.comment = spans.last().map(|span| span.style);
        }
        Some(spans)
    }
}

fn is_line_comment(path: &ScopeStack) -> bool {
    LINE_COMMENT.is_some_and(|comment| {
        let mut scopes = path.as_slice().iter();
        scopes.any(|scope| comment.is_prefix_of(*scope))
    })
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
