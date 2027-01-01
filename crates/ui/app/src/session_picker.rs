//! The Session Picker: the standalone screen `miso --resume` shows when it is given no Session
//! id. It lists the root Sessions launched from the current directory, newest first, in the
//! alternate screen, and returns the one the user chose.
//!
//! It is not a View: it reads no Store, draws no Session and runs before Miso is a Client, so it
//! takes plain rows and the Theme, and holds its own selection. Its terminal is the UI's
//! [`StandaloneTerminal`], so the shell gets the terminal back however the screen ends.

use std::io;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use miso_core::config::ThemeName;
use miso_ui_components::ScrollList;
use miso_ui_components::theme::{UiTheme, colors};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use self::input::{Wake, wait_for_input};
use crate::realm::{CrashReports, StandaloneTerminal, process_tty};

mod input;

/// What the picker's title row says.
const TITLE: &str = "Resume a Session";
/// The key hint under the list.
const HINT: &str = "↑/↓ select · PgUp/PgDn page · Enter resume · Esc close";
/// The key hint when the terminal is too narrow for the whole of it.
const HINT_SHORT: &str = "↑/↓ select · Enter resume · Esc close";
/// The mark a highlighted row carries, as the Modal pickers mark theirs.
const HIGHLIGHT: &str = "> ";
/// The mark an unhighlighted row carries, as wide as [`HIGHLIGHT`] so the titles line up.
const BLANK: &str = "  ";
/// What a title cut short ends in.
const ELLIPSIS: &str = "…";

/// One row of the picker: what the user knows a Session by. The title and the recency are plain
/// text, as `miso sessions` writes them, and are cleaned again in case they are not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub title: String,
    pub recency: String,
}

/// How long one wait for a key lasts before the quit flag is looked at again. A signal ends a
/// wait at once, as the terminal's hang-up does: the bound is what the UI's run loop gives its
/// own wait.
const WAIT_SLICE: Duration = Duration::from_millis(250);

/// Runs the Session Picker over `rows`, newest first, and returns the index of the row the user
/// chose, or `None` when they left: Esc or Ctrl-C, the `quit` flag set by a signal, or the
/// terminal gone. `rows` must not be empty: the caller says so before opening a picker with
/// nothing in it. Every way out gives the terminal back before it returns.
pub fn pick(theme: ThemeName, rows: &[Row], quit: &AtomicBool) -> io::Result<Option<usize>> {
    // A panic on this screen has to give the shell its terminal back before anything else. It
    // is declared first so it drops last, once the terminal has been given back.
    let _crash_reports = CrashReports::install();
    let mut terminal = StandaloneTerminal::new()?;
    let result = run(&mut terminal, colors(theme), rows, quit);
    let restore = terminal.restore();
    match (result, restore) {
        (Err(error), Err(restore_error)) => {
            tracing::error!(%restore_error, "terminal restore failed after the picker failed");
            Err(error)
        }
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(chosen), Ok(())) => Ok(chosen),
    }
}

/// Reads keys until the user chooses a row or leaves, drawing each change.
fn run(
    terminal: &mut StandaloneTerminal,
    theme: &UiTheme,
    rows: &[Row],
    quit: &AtomicBool,
) -> io::Result<Option<usize>> {
    let mut picker = Picker::new(rows);
    // The terminal crossterm reads keys from. The picker waits on it itself, because a blocking
    // `crossterm::event::read` is ended by neither a signal nor a hang-up: it would keep the
    // terminal raw on a signal and spin on a terminal that has gone.
    let tty = process_tty()?;
    terminal.draw(|frame| picker.draw(frame, theme))?;
    loop {
        match wait_for_input(&tty, WAIT_SLICE, quit)? {
            // Signalled, or the terminal is gone: leave without choosing.
            Wake::Quit | Wake::Gone => return Ok(None),
            Wake::Quiet => continue,
            Wake::Input => {}
        }
        // Take everything that is waiting, without blocking.
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) => match picker.on_key(&key) {
                    Some(Answer::Chosen(index)) => return Ok(Some(index)),
                    Some(Answer::Left) => return Ok(None),
                    Some(Answer::Moved) => terminal.draw(|frame| picker.draw(frame, theme))?,
                    None => {}
                },
                // A resize draws the whole new screen.
                Event::Resize(..) => terminal.draw(|frame| picker.draw(frame, theme))?,
                _ => {}
            }
        }
    }
}

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Moved,
    Chosen(usize),
    Left,
}

/// Where a key moves the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Movement {
    Previous,
    Next,
    /// A page at a time: one row less than the list, so no row is skipped.
    PageUp,
    PageDown,
    First,
    Last,
}

/// The picker's selection and window: the state a key changes and a draw reads.
struct Picker<'a> {
    rows: &'a [Row],
    /// The highlighted row, starting on the first: the most recent.
    selected: usize,
    /// Rows the list has room for at the last draw, the size of a page.
    window: usize,
    /// The rows as drawn, scrolled to keep the highlighted one in view.
    list: ScrollList,
}

impl<'a> Picker<'a> {
    fn new(rows: &'a [Row]) -> Self {
        Self {
            rows,
            selected: 0,
            window: 0,
            list: ScrollList::default(),
        }
    }

    /// Applies `key` and says what it did: moved the selection, chose the highlighted row, or
    /// left without choosing. A key the picker does not bind does nothing. A held-down key
    /// repeats its movement, as it does in a text field; choosing or leaving never repeats.
    fn on_key(&mut self, key: &KeyEvent) -> Option<Answer> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let movement = match key.code {
            KeyCode::Up => Some(Movement::Previous),
            KeyCode::Char('p' | 'P') if ctrl => Some(Movement::Previous),
            KeyCode::Down => Some(Movement::Next),
            KeyCode::Char('n' | 'N') if ctrl => Some(Movement::Next),
            KeyCode::PageUp => Some(Movement::PageUp),
            KeyCode::PageDown => Some(Movement::PageDown),
            KeyCode::Home => Some(Movement::First),
            KeyCode::End => Some(Movement::Last),
            _ => None,
        };
        if let Some(movement) = movement {
            // A release does nothing: only a press or an autorepeat moves.
            return (key.kind != KeyEventKind::Release).then(|| self.move_to(movement));
        }
        // Choosing and leaving happen once, on the press.
        if key.kind != KeyEventKind::Press {
            return None;
        }
        match key.code {
            KeyCode::Char('c' | 'C') if ctrl => Some(Answer::Left),
            KeyCode::Esc => Some(Answer::Left),
            KeyCode::Enter => self
                .rows
                .get(self.selected)
                .map(|_| Answer::Chosen(self.selected)),
            _ => None,
        }
    }

    /// Moves the selection, clamped to the rows there are, and has the list follow it.
    fn move_to(&mut self, movement: Movement) -> Answer {
        let last = self.rows.len().saturating_sub(1);
        let page = self.window.saturating_sub(1).max(1);
        self.selected = match movement {
            Movement::Previous => self.selected.saturating_sub(1),
            Movement::Next => (self.selected + 1).min(last),
            Movement::PageUp => self.selected.saturating_sub(page),
            Movement::PageDown => (self.selected + page).min(last),
            Movement::First => 0,
            Movement::Last => last,
        };
        // The mark moves with the selection, so the rows are built again.
        self.list.invalidate();
        Answer::Moved
    }

    /// Draws the whole screen: the title, the rows the terminal has room for, and the hint.
    fn draw(&mut self, frame: &mut Frame<'_>, theme: &UiTheme) {
        let area = frame.area();
        if area.height == 0 || area.width == 0 {
            return;
        }
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(TITLE, theme.primary_bold))),
            Rect { height: 1, ..area },
        );
        if area.height == 1 {
            return;
        }
        let body = Rect {
            y: area.y + 1,
            height: area.height - 2,
            ..area
        };
        self.window = usize::from(body.height).max(1);
        let (rows, selected) = (self.rows, self.selected);
        // The window follows the highlighted row on every draw.
        self.list.follow_selection();
        self.list.fit(area.width, |width| {
            let lines = rows
                .iter()
                .enumerate()
                .map(|(index, row)| row_line(row, index == selected, width, theme))
                .collect();
            (lines, selected, 0)
        });
        self.list.render(frame, body);
        let hint = Rect {
            y: area.y + area.height - 1,
            height: 1,
            ..area
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                hint_text(area.width),
                theme.secondary,
            ))),
            hint,
        );
    }
}

/// The hint at the bottom: the whole of it when it fits, a shorter one when it does not.
fn hint_text(width: u16) -> &'static str {
    if display_width(HINT) <= usize::from(width) {
        HINT
    } else {
        HINT_SHORT
    }
}

/// One row: the highlight mark, the title cut to what the row leaves, then the recency at the
/// right edge. The recency is never cut: the room it does not need goes to the title.
fn row_line(row: &Row, highlighted: bool, width: u16, theme: &UiTheme) -> Line<'static> {
    let room = usize::from(width);
    let recency = sanitize(&row.recency);
    let recency_width = display_width(&recency);
    let highlight = if highlighted { HIGHLIGHT } else { BLANK };
    let mark_style = if highlighted {
        theme.accent_bold
    } else {
        Style::default()
    };
    let title_style = if highlighted {
        theme.accent_bold
    } else {
        theme.primary
    };
    // The mark and a gap of one column before the recency. A terminal too narrow for both drops
    // the mark first, so the recency is still drawn whole.
    let mark = if display_width(highlight) + 1 + recency_width <= room {
        highlight
    } else {
        ""
    };
    let gap = usize::from(!mark.is_empty());
    let title = ellipsize(
        &sanitize(&row.title),
        room.saturating_sub(display_width(mark) + gap + recency_width),
    );
    let pad = room.saturating_sub(display_width(mark) + display_width(&title) + recency_width);
    Line::from(vec![
        Span::styled(mark, mark_style),
        Span::styled(title, title_style),
        Span::raw(" ".repeat(pad)),
        Span::styled(recency, theme.secondary),
    ])
}

/// `text` as one safe line: a title comes from a stored Session, which the model wrote.
fn sanitize(text: &str) -> String {
    miso_core::text::one_line(text)
}

/// `text` cut to `room` display columns, ending in `…` when it is cut. A character wider than the
/// columns left is never split. Nothing when there is no room for a column at all.
fn ellipsize(text: &str, room: usize) -> String {
    if display_width(text) <= room {
        return text.to_string();
    }
    if room <= display_width(ELLIPSIS) {
        return ELLIPSIS.chars().take(room).collect();
    }
    let mut out = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let next = UnicodeWidthStr::width(grapheme);
        if used + next + display_width(ELLIPSIS) > room {
            break;
        }
        out.push_str(grapheme);
        used += next;
    }
    out.push_str(ELLIPSIS);
    out
}

/// The columns `text` takes when drawn, counted by grapheme so a combining mark or an emoji made
/// of several parts counts once, as ratatui lays it out.
fn display_width(text: &str) -> usize {
    text.graphemes(true).map(UnicodeWidthStr::width).sum()
}

#[cfg(test)]
mod tests;
