//! Code to coloured spans, and the cache that keeps them while an answer streams.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/render/highlight.rs` and
//! `render/highlight_streaming.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: the theme is an argument, not a global, and one cache holds the parser state
//! of every block of a turn, found again by its language and text. Theme choice, custom themes,
//! diff colours and shell commands are left out.

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use std::sync::LazyLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{self, FontStyle, HighlightState, Theme};
use syntect::parsing::{ParseState, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

const MAX_BYTES: usize = 512 * 1024;
const MAX_LINES: usize = 10_000;
const MAX_LINE_BYTES: usize = 4 * 1024;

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

/// The complete lines of a block, coloured, and the parser as they left it.
struct Block {
    syntax: &'static SyntaxReference,
    source: String,
    lines: Vec<Spans>,
    state: (HighlightState, ParseState),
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
        if code.len() > MAX_BYTES
            || code.lines().count() > MAX_LINES
            || code.lines().any(|line| line.len() > MAX_LINE_BYTES)
        {
            return None;
        }
        let theme = THEMES.get(theme);
        // An open block may end in part of a line, which the parser must see again later.
        let (complete, partial) = code.split_at(code.rfind('\n').map_or(0, |at| at + 1));
        let same = |block: &Block| std::ptr::eq(block.syntax, syntax) && block.source == complete;
        let at = match self.used.iter().position(same) {
            Some(at) => at,
            None => {
                let block = self.extend(syntax, complete, theme)?;
                self.used.push(block);
                self.used.len() - 1
            }
        };
        let block = &self.used[at];
        let mut lines = block.lines.clone();
        if !partial.is_empty() {
            let (highlight, parse) = block.state.clone();
            let mut highlighter = HighlightLines::from_state(theme, highlight, parse);
            lines.push(spans(&mut highlighter, partial)?);
        }
        Some(lines)
    }

    /// The block for `source`, built on the longest kept one that it begins with.
    fn extend(
        &mut self,
        syntax: &'static SyntaxReference,
        source: &str,
        theme: &Theme,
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
                state: HighlightLines::new(syntax, theme).state(),
            },
        };
        let appended = &source[block.source.len()..];
        if !appended.is_empty() {
            let (highlight, parse) = block.state;
            let mut highlighter = HighlightLines::from_state(theme, highlight, parse);
            for line in LinesWithEndings::from(appended) {
                block.lines.push(spans(&mut highlighter, line)?);
            }
            block.source.push_str(appended);
            block.state = highlighter.state();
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

fn spans(highlighter: &mut HighlightLines<'_>, line: &str) -> Option<Spans> {
    let ranges = highlighter.highlight_line(line, &SYNTAXES).ok()?;
    Some(
        ranges
            .into_iter()
            .filter_map(|(style, text)| {
                let text = text.trim_end_matches(['\n', '\r']);
                (!text.is_empty()).then(|| Span::styled(text.to_string(), convert(style)))
            })
            .collect(),
    )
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
