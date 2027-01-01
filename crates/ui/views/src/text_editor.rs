//! The plain text editor the Composer, the prompt notes and find's query share.
//!
//! A [`TextEditor`] owns the wrapping `TextArea`, the blink, paste cleaning and the
//! 32,000-character input limit. It knows no pickers, no
//! submission and no history: the Composer wraps it and adds those, and the Approval and
//! Question notes use it as it is.

use crate::prompt::{Clock, system_clock};
use miso_core::input_limits::{INPUT_LIMIT_ERROR, MAX_USER_INPUT_CHARS, input_fits};
use miso_core::keymap::{Chord, EditCommand, KeyAction, Keymap, Resolution};
use miso_core::view_state::{CursorShape, CursorStyle};
use miso_ui_components::text::{self, sanitize_terminal_text};
use miso_ui_components::theme::UiTheme;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tui_textarea::{CursorMove, CursorRenderMode, TextArea, WrapMode};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::Component;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::{Position as Cell, Rect};
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::{State, StateValue};

mod cursor;

#[cfg(test)]
mod tests;

/// The cursor flips this often, counted on the clock from when it was last shown steady.
const BLINK_PERIOD: Duration = Duration::from_millis(500);

/// One edit of the text: what a key does to the draft or the cursor.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EditAction {
    Type(char),
    Move(Direction),
    GoTo(Position),
    Delete,
    Cancel,
    Newline,
    DelLineByEnd,
    DelLineByHead,
    DelWord,
    DelNextWord,
    MoveWordBack,
    MoveWordForward,
}

impl From<EditCommand> for EditAction {
    fn from(command: EditCommand) -> Self {
        match command {
            EditCommand::CursorLeft => Self::Move(Direction::Left),
            EditCommand::CursorRight => Self::Move(Direction::Right),
            EditCommand::CursorUp => Self::Move(Direction::Up),
            EditCommand::CursorDown => Self::Move(Direction::Down),
            EditCommand::WordBack => Self::MoveWordBack,
            EditCommand::WordForward => Self::MoveWordForward,
            EditCommand::LineStart => Self::GoTo(Position::Begin),
            EditCommand::LineEnd => Self::GoTo(Position::End),
            EditCommand::DeleteForward => Self::Cancel,
            EditCommand::DeleteWordBack => Self::DelWord,
            EditCommand::DeleteWordForward => Self::DelNextWord,
            EditCommand::DeleteToEnd => Self::DelLineByEnd,
            EditCommand::DeleteToStart => Self::DelLineByHead,
            EditCommand::Tab => Self::Type('\t'),
        }
    }
}

impl EditAction {
    /// The edit `key` stands for under `keymap`: a bound edit or newline, else typing. `None`
    /// for keys that are not editing (submit, interrupt, ...).
    pub(crate) fn resolve(keymap: &Keymap, key: &KeyEvent) -> Option<Self> {
        match keymap.resolve(&[], Chord::from(key)) {
            Resolution::Bound(KeyAction::Edit(command)) => Some(command.into()),
            Resolution::Bound(KeyAction::Newline) => Some(Self::Newline),
            _ => Self::typed(key),
        }
    }

    /// The edit for typing: a plain or Shift character types, Backspace deletes; `None` for
    /// any other key.
    pub(crate) fn typed(key: &KeyEvent) -> Option<Self> {
        match key.code {
            Key::Backspace => Some(Self::Delete),
            Key::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                Some(Self::Type(ch))
            }
            _ => None,
        }
    }
}

pub(crate) struct TextEditor {
    clock: Clock,
    keymap: Arc<Keymap>,
    /// When the cursor was last shown steady; it is shown for the first period and flips each one.
    blink_origin: Instant,
    cursor_visible: bool,
    cursor: CursorStyle,
    limit_error: bool,
    /// Whether the editor has the keyboard; an editor without it draws no cursor.
    focused: bool,
    /// Wraps long lines at the width it was last drawn in, so the cursor steps through the
    /// wrapped rows.
    widget: TextArea<'static>,
    theme: UiTheme,
}

impl TextEditor {
    pub(crate) fn new(theme: UiTheme) -> Self {
        let clock = system_clock();
        let mut widget = TextArea::default();
        widget.set_wrap_mode(WrapMode::WordOrGlyph);
        widget.set_tab_length(4);
        let mut editor = Self {
            blink_origin: clock(),
            clock,
            keymap: Arc::default(),
            cursor_visible: true,
            cursor: CursorStyle::default(),
            limit_error: false,
            focused: false,
            widget,
            theme: theme.clone(),
        };
        editor.set_theme(theme);
        editor
    }

    /// Reads time from `clock` instead of the wall clock.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.blink_origin = clock();
        self.clock = clock;
        self
    }

    /// Resolves keys through `keymap` instead of the defaults.
    pub(crate) fn with_keymap(mut self, keymap: Arc<Keymap>) -> Self {
        self.keymap = keymap;
        self
    }

    /// Whether a cursor is on show: not while the editor lacks the keyboard or between blinks.
    fn shows_cursor(&self) -> bool {
        self.focused && self.cursor_visible
    }

    pub(crate) fn theme(&self) -> &UiTheme {
        &self.theme
    }

    /// The text.
    pub(crate) fn text(&self) -> String {
        self.widget.lines().join("\n")
    }

    /// Rows the text takes at `width`, wrapped, never fewer than one.
    pub(crate) fn rows(&mut self, width: u16) -> u16 {
        self.widget.measure(width.max(1)).content_rows.max(1)
    }

    /// Flags or clears the input-limit error.
    pub(crate) fn set_limit_error(&mut self, flagged: bool) {
        self.limit_error = flagged;
    }

    /// Whether the last edit was refused, or the text came in over the input limit.
    pub(crate) fn limit_error(&self) -> bool {
        self.limit_error
    }

    /// Whether `action` may run: an insertion that would pass the input limit is refused, and
    /// the refusal is flagged.
    pub(crate) fn admits(&mut self, action: &EditAction) -> bool {
        match self.added_chars(action) {
            Some(added) => self.allow_insertion(added),
            None => true,
        }
    }

    fn allow_insertion(&mut self, added: usize) -> bool {
        let fits = self.text().chars().count().saturating_add(added) <= MAX_USER_INPUT_CHARS;
        self.limit_error = !fits;
        fits
    }

    fn added_chars(&self, action: &EditAction) -> Option<usize> {
        match action {
            EditAction::Type('\t') => Some(self.tab_spaces()),
            EditAction::Type(_) | EditAction::Newline => Some(1),
            _ => None,
        }
    }

    /// The spaces from the cursor to the next Tab stop, counted in the cells the line is drawn in.
    /// The widget's own Tab leaves out halfwidth katakana sound marks.
    fn tab_spaces(&self) -> usize {
        let (row, col) = self.widget.cursor();
        let before: String = self.widget.lines()[row].chars().take(col).collect();
        4 - text::width(&sanitize_terminal_text(&before)) % 4
    }

    /// Moves the cursor: `Visual` when it moved, else `NoChange`.
    fn step(&mut self, to: CursorMove) -> CmdResult {
        let before = self.widget.cursor();
        self.widget.move_cursor(to);
        if self.widget.cursor() == before {
            CmdResult::NoChange
        } else {
            CmdResult::Visual
        }
    }

    /// Applies one edit. A refused insertion changes nothing.
    pub(crate) fn edit(&mut self, action: &EditAction) -> CmdResult {
        if !self.admits(action) {
            return CmdResult::NoChange;
        }
        let changed = match action {
            EditAction::Move(Direction::Up) => return self.step(CursorMove::Up),
            EditAction::Move(Direction::Down) => return self.step(CursorMove::Down),
            EditAction::Move(Direction::Left) => return self.step(CursorMove::Back),
            EditAction::Move(Direction::Right) => return self.step(CursorMove::Forward),
            EditAction::GoTo(Position::Begin) => return self.step(CursorMove::Head),
            EditAction::GoTo(Position::End) => return self.step(CursorMove::End),
            EditAction::MoveWordBack => return self.step(CursorMove::WordBack),
            EditAction::MoveWordForward => return self.step(CursorMove::WordForward),
            EditAction::GoTo(Position::At(_)) => return CmdResult::NoChange,
            EditAction::Type('\t') => self.widget.insert_str(" ".repeat(self.tab_spaces())),
            EditAction::Type(ch) => {
                self.widget.insert_char(*ch);
                true
            }
            EditAction::Newline => {
                self.widget.insert_newline();
                true
            }
            EditAction::Delete => self.widget.delete_char(),
            EditAction::Cancel => self.widget.delete_next_char(),
            EditAction::DelLineByEnd => self.widget.delete_line_by_end(),
            EditAction::DelLineByHead => self.widget.delete_line_by_head(),
            EditAction::DelWord => self.widget.delete_word(),
            EditAction::DelNextWord => self.widget.delete_next_word(),
        };
        if !changed {
            return CmdResult::NoChange;
        }
        self.limit_error = !input_fits(&self.text());
        CmdResult::Changed(State::None)
    }

    /// The edit `key` stands for here; `None` for a key that is not editing.
    pub(crate) fn action(&self, key: &KeyEvent) -> Option<EditAction> {
        EditAction::resolve(&self.keymap, key)
    }

    /// Applies the edit a key stands for; any other key changes nothing.
    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> CmdResult {
        match self.action(key) {
            Some(action) => self.edit(&action),
            None => CmdResult::NoChange,
        }
    }

    /// Inserts pasted text after cleaning it of terminal escapes. Returns the text inserted, or
    /// `None` when it would pass the input limit and nothing was inserted.
    pub(crate) fn paste(&mut self, text: &str) -> Option<String> {
        // Terminals send a pasted line break as `\r`, which the sanitizer would drop.
        let sanitized = sanitize_terminal_text(&text.replace("\r\n", "\n").replace('\r', "\n"));
        if !self.allow_insertion(sanitized.chars().count()) {
            return None;
        }
        self.widget.insert_str(&sanitized);
        Some(sanitized)
    }

    /// Draws `ranges`, byte ranges of the text that each lie within a line, in the accent
    /// colour from now on, replacing any set before.
    pub(crate) fn set_highlights(&mut self, ranges: &[Range<usize>]) {
        let mut spans = Vec::with_capacity(ranges.len());
        let mut line_start = 0;
        for (row, line) in self.widget.lines().iter().enumerate() {
            let line_end = line_start + line.len();
            spans.extend(
                ranges
                    .iter()
                    .filter(|range| range.start >= line_start && range.end <= line_end)
                    .map(|range| {
                        (
                            (row, range.start - line_start),
                            (row, range.end - line_start),
                        )
                    }),
            );
            line_start = line_end + 1;
        }
        let style = self.theme.primary_bold.fg(self.theme.accent);
        self.widget.clear_custom_highlight();
        for span in spans {
            // Any priority below the cursor's keeps the cursor on top.
            self.widget.custom_highlight(span, style, 1);
        }
    }

    /// The column and row of the cell just past the text, as last drawn in `area`; `None` when
    /// it is out of view or the last row is full.
    pub(crate) fn end_of_text(&self, area: Rect) -> Option<(u16, u16)> {
        let lines = self.widget.lines();
        let end = (lines.len() - 1, lines.last()?.chars().count());
        // The widget only maps cells to text, clamping those past a line's or the text's end.
        let is_end =
            |column, row| self.widget.cursor_at_position(Cell::new(column, row)) == Some(end);
        let last_column = area.right().checked_sub(1)?;
        let row = (area.y..area.bottom()).find(|&row| is_end(last_column, row))?;
        let column = (area.x..area.right()).find(|&column| is_end(column, row))?;
        Some((column, row))
    }

    /// Switches to `theme`; the text and cursor are kept.
    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.widget.set_style(theme.primary_bold);
        // The cursor's line looks like the rest; the cursor alone marks it.
        self.widget.set_cursor_line_style(theme.primary_bold);
        self.theme = theme;
    }

    /// Draws the cursor in `style` from now on.
    pub(crate) fn set_cursor(&mut self, style: CursorStyle) {
        self.cursor = style;
    }

    /// Whether the editor has the keyboard; an editor without it draws no cursor.
    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// The blink is a pure function of clock time, so drawing more often does not change it.
    pub(crate) fn blink(&mut self) {
        let elapsed = (self.clock)().saturating_duration_since(self.blink_origin);
        self.cursor_visible = !self.cursor.blink
            || (elapsed.as_millis() / BLINK_PERIOD.as_millis()).is_multiple_of(2);
    }

    /// Shows the cursor and restarts its blink, as after a picker selection.
    pub(crate) fn reset_cursor(&mut self) {
        self.blink_origin = (self.clock)();
        self.cursor_visible = true;
    }

    /// Draws the text in `area`, with no chrome and no error line. A bar lies between two cells, so
    /// it is the terminal's own cursor; the other shapes are the cell's style.
    pub(crate) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let bar = self.cursor.shape == CursorShape::Bar;
        self.widget.set_cursor_render_mode(if bar {
            CursorRenderMode::Hidden
        } else {
            CursorRenderMode::Cell
        });
        self.widget
            .set_cursor_style(match (self.shows_cursor(), self.cursor.shape) {
                (true, CursorShape::Block) => self.theme.accent_bold.reversed(),
                (true, CursorShape::Underline) => self.theme.accent_bold.underlined(),
                (true, CursorShape::Bar) | (false, _) => Style::default(),
            });
        frame.render_widget(&self.widget, area);
        if bar
            && self.shows_cursor()
            && let Some(position) = self.widget.rendered_cursor_position()
        {
            frame.set_cursor_position(position);
        }
    }
}

/// The editor on its own, as a note: the text, with the limit error on the row below it.
impl Component for TextEditor {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.height == 0 || area.width == 0 {
            return;
        }
        self.blink();
        let mut editor_area = area;
        if self.limit_error {
            editor_area.height = editor_area.height.saturating_sub(1);
            frame.render_widget(
                Paragraph::new(INPUT_LIMIT_ERROR).style(self.theme.secondary),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        }
        if editor_area.height > 0 {
            self.draw(frame, editor_area);
        }
    }

    fn query<'a>(&'a self, attr: Attribute) -> Option<QueryResult<'a>> {
        (attr == Attribute::Focus).then(|| QueryResult::Owned(AttrValue::Flag(self.focused)))
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if let (Attribute::Focus, AttrValue::Flag(focused)) = (attr, value) {
            self.focused = focused;
        }
    }

    fn state(&self) -> State {
        State::Vec(
            self.widget
                .lines()
                .iter()
                .map(|line| StateValue::String(line.clone()))
                .collect(),
        )
    }

    /// All editing goes through [`TextEditor::edit`].
    fn perform(&mut self, _cmd: Cmd) -> CmdResult {
        CmdResult::NoChange
    }
}
