//! The plain text editor the Composer and the prompt notes share.
//!
//! A [`TextEditor`] owns the `TextArea`, the cursor (and the hints the widget does not expose),
//! the blink, paste cleaning and the 32,000-character input limit. It knows no pickers, no
//! submission and no history: the Composer wraps it and adds those, and the Approval and
//! Question notes use it as it is.

use crate::input_limits::{INPUT_LIMIT_ERROR, MAX_USER_INPUT_CHARS, input_fits};
use crate::ui::realm::components::prompt::{Clock, system_clock};
use crate::ui::theme::UiTheme;
use crate::ui::views::text::sanitize_terminal_text;
use std::ops::Range;
use std::time::{Duration, Instant};
use tui_realm_textarea::{
    TEXTAREA_CMD_DEL_LINE_BY_END, TEXTAREA_CMD_DEL_LINE_BY_HEAD, TEXTAREA_CMD_DEL_NEXT_WORD,
    TEXTAREA_CMD_DEL_WORD, TEXTAREA_CMD_MOVE_WORD_BACK, TEXTAREA_CMD_MOVE_WORD_FORWARD,
    TEXTAREA_CMD_NEWLINE, TEXTAREA_CURSOR_LINE_STYLE, TEXTAREA_CURSOR_STYLE, TextArea,
};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::Component;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, BorderSides, Borders, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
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

impl EditAction {
    /// The edit a key stands for; `None` for keys that are not editing (submit, interrupt, ...).
    pub(crate) fn from_key(key: &KeyEvent) -> Option<Self> {
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_alt = key.modifiers.contains(KeyModifiers::ALT);
        let is_modified_enter = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);

        match key.code {
            Key::Enter if is_modified_enter => Some(Self::Newline),
            Key::Char('b' | 'B') if is_ctrl => Some(Self::Move(Direction::Left)),
            Key::Char('f' | 'F') if is_ctrl => Some(Self::Move(Direction::Right)),
            Key::Char('p' | 'P') if is_ctrl => Some(Self::Move(Direction::Up)),
            Key::Char('n' | 'N') if is_ctrl => Some(Self::Move(Direction::Down)),
            Key::Char('a' | 'A') if is_ctrl => Some(Self::GoTo(Position::Begin)),
            Key::Char('e' | 'E') if is_ctrl => Some(Self::GoTo(Position::End)),
            Key::Char('d' | 'D') if is_ctrl => Some(Self::Cancel),
            Key::Char('k' | 'K') if is_ctrl => Some(Self::DelLineByEnd),
            Key::Char('u' | 'U') if is_ctrl => Some(Self::DelLineByHead),
            Key::Char('w' | 'W') if is_ctrl => Some(Self::DelWord),
            Key::Backspace if is_alt => Some(Self::DelWord),
            Key::Char('b' | 'B') if is_alt => Some(Self::MoveWordBack),
            Key::Char('f' | 'F') if is_alt => Some(Self::MoveWordForward),
            Key::Char('d' | 'D') if is_alt => Some(Self::DelNextWord),
            Key::Backspace => Some(Self::Delete),
            Key::Delete => Some(Self::Cancel),
            Key::Left => Some(Self::Move(Direction::Left)),
            Key::Right => Some(Self::Move(Direction::Right)),
            Key::Up => Some(Self::Move(Direction::Up)),
            Key::Down => Some(Self::Move(Direction::Down)),
            Key::Home => Some(Self::GoTo(Position::Begin)),
            Key::End => Some(Self::GoTo(Position::End)),
            Key::Tab => Some(Self::Type('\t')),
            Key::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                Some(Self::Type(ch))
            }
            _ => None,
        }
    }

    fn command(&self) -> Cmd {
        match self {
            Self::Type(ch) => Cmd::Type(*ch),
            Self::Move(direction) => Cmd::Move(*direction),
            Self::GoTo(position) => Cmd::GoTo(*position),
            Self::Delete => Cmd::Delete,
            Self::Cancel => Cmd::Cancel,
            Self::Newline => Cmd::Custom(TEXTAREA_CMD_NEWLINE),
            Self::DelLineByEnd => Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_END),
            Self::DelLineByHead => Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_HEAD),
            Self::DelWord => Cmd::Custom(TEXTAREA_CMD_DEL_WORD),
            Self::DelNextWord => Cmd::Custom(TEXTAREA_CMD_DEL_NEXT_WORD),
            Self::MoveWordBack => Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_BACK),
            Self::MoveWordForward => Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_FORWARD),
        }
    }
}

pub(crate) struct TextEditor {
    clock: Clock,
    /// When the cursor was last shown steady; it is shown for the first period and flips each one.
    blink_origin: Instant,
    cursor_visible: bool,
    limit_error: bool,
    /// Whether the editor has the keyboard; kept here because rebuilding the `TextArea` drops it.
    focused: bool,
    component: TextArea<'static>,
    theme: UiTheme,
    line_count: usize,
    cursor_column_hint: Option<usize>,
    cursor_index_hint: Option<usize>,
}

impl TextEditor {
    pub(crate) fn new(theme: UiTheme) -> Self {
        let clock = system_clock();
        Self {
            blink_origin: clock(),
            clock,
            cursor_visible: true,
            limit_error: false,
            focused: false,
            component: Self::textarea(theme.clone(), true, false),
            theme,
            line_count: 1,
            cursor_column_hint: Some(0),
            cursor_index_hint: Some(0),
        }
    }

    /// Reads time from `clock` instead of the wall clock.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.blink_origin = clock();
        self.clock = clock;
        self
    }

    fn cursor_style(theme: &UiTheme, visible: bool) -> Style {
        if visible {
            theme.accent_bold.reversed()
        } else {
            Style::default()
        }
    }

    fn textarea(theme: UiTheme, cursor_visible: bool, focused: bool) -> TextArea<'static> {
        let mut textarea = TextArea::default()
            .borders(Borders::default().sides(BorderSides::NONE))
            .layout_margin(0)
            .style(theme.primary_bold)
            .cursor_style(Self::cursor_style(&theme, cursor_visible))
            .cursor_line_style(theme.secondary)
            .tab_length(4);
        textarea.attr(Attribute::Focus, AttrValue::Flag(focused));
        textarea
    }

    pub(crate) fn theme(&self) -> &UiTheme {
        &self.theme
    }

    /// The text.
    pub(crate) fn text(&self) -> String {
        match self.component.state() {
            State::Vec(lines) => lines
                .into_iter()
                .map(|line| match line {
                    StateValue::String(line) => line,
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        }
    }

    /// Lines in the text, never fewer than one.
    pub(crate) fn line_count(&self) -> usize {
        self.line_count.max(1)
    }

    fn recount_lines(&mut self) {
        if let State::Vec(lines) = self.component.state() {
            self.line_count = lines.len();
        }
    }

    /// Flags or clears the input-limit error.
    pub(crate) fn set_limit_error(&mut self, flagged: bool) {
        self.limit_error = flagged;
    }

    /// Whether the last edit was refused, or the text came in over the input limit.
    pub(crate) fn limit_error(&self) -> bool {
        self.limit_error
    }

    /// The cursor's char offset, when it is known.
    pub(crate) fn cursor(&self) -> Option<usize> {
        self.cursor_index_hint.or(self.cursor_column_hint)
    }

    /// Empties the text and puts the cursor at the start.
    pub(crate) fn clear(&mut self) {
        self.limit_error = false;
        self.component = Self::textarea(self.theme.clone(), self.cursor_visible, self.focused);
        self.line_count = 1;
        self.cursor_column_hint = Some(0);
        self.cursor_index_hint = Some(0);
    }

    /// Replaces the text and puts the cursor at its end, as when a draft is loaded. Text over the
    /// input limit is kept but flagged: it can shrink, not grow.
    pub(crate) fn restore(&mut self, text: &str) {
        self.clear();
        self.component.paste(text);
        self.recount_lines();
        self.line_count = self.line_count.max(1);
        self.cursor_index_hint = Some(text.chars().count());
        self.cursor_column_hint =
            Some(text.rsplit('\n').next().unwrap_or_default().chars().count());
        self.limit_error = !input_fits(text);
    }

    /// Whether `action` may run: an insertion that would pass the input limit is refused, and
    /// the refusal is flagged.
    pub(crate) fn admits(&mut self, action: &EditAction) -> bool {
        match self.added_chars(&action.command()) {
            Some(added) => self.allow_insertion(added),
            None => true,
        }
    }

    fn allow_insertion(&mut self, added: usize) -> bool {
        let fits = self.text().chars().count().saturating_add(added) <= MAX_USER_INPUT_CHARS;
        self.limit_error = !fits;
        fits
    }

    fn added_chars(&self, cmd: &Cmd) -> Option<usize> {
        match cmd {
            Cmd::Type('\t') => {
                let text = self.text();
                let column = text
                    .chars()
                    .take(
                        self.cursor_index_hint
                            .unwrap_or_else(|| text.chars().count()),
                    )
                    .fold(0, |column, ch| {
                        if ch == '\n' {
                            0
                        } else {
                            column + unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
                        }
                    });
                Some(4 - column % 4)
            }
            Cmd::Type(_) | Cmd::Custom(TEXTAREA_CMD_NEWLINE) => Some(1),
            _ => None,
        }
    }

    /// Applies one edit and keeps the cursor hints in step. A refused insertion changes nothing.
    pub(crate) fn edit(&mut self, action: &EditAction) -> CmdResult {
        if !self.admits(action) {
            return CmdResult::NoChange;
        }
        let previous_text = self.text();
        let result = self.perform(action.command());
        self.update_cursor_hint(action, &previous_text);
        if matches!(result, CmdResult::Changed(_)) {
            self.recount_lines();
        }
        result
    }

    /// Applies the edit a key stands for; any other key changes nothing.
    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> CmdResult {
        match EditAction::from_key(key) {
            Some(action) => self.edit(&action),
            None => CmdResult::NoChange,
        }
    }

    /// Inserts pasted text after cleaning it of terminal escapes. Returns the text inserted, or
    /// `None` when it would pass the input limit and nothing was inserted.
    pub(crate) fn paste(&mut self, text: &str) -> Option<String> {
        let sanitized = sanitize_terminal_text(text);
        if !self.allow_insertion(sanitized.chars().count()) {
            return None;
        }
        let previous_text = self.text();
        self.component.paste(&sanitized);
        self.update_cursor_hint_after_paste(&previous_text, &sanitized);
        self.recount_lines();
        Some(sanitized)
    }

    /// Replaces the chars in `range` with `replacement` and puts the cursor after it. A
    /// replacement that would grow the text past the input limit is refused and flagged.
    pub(crate) fn replace_range(&mut self, range: Range<usize>, replacement: &str) {
        let chars = self.text().chars().collect::<Vec<_>>();
        let end = range.end.min(chars.len());
        let start = range.start.min(end);
        let suffix_len = chars.len() - end;
        let prefix = chars[..start].iter().collect::<String>();
        let suffix = chars[end..].iter().collect::<String>();
        let next_text = format!("{prefix}{replacement}{suffix}");
        if !input_fits(&next_text) && next_text.chars().count() >= chars.len() {
            self.limit_error = true;
            return;
        }
        self.limit_error = !input_fits(&next_text);

        self.component = Self::textarea(self.theme.clone(), self.cursor_visible, self.focused);
        self.component.paste(&next_text);
        for _ in 0..suffix_len {
            let _ = self.component.perform(Cmd::Move(Direction::Left));
        }
        self.recount_lines();

        let next_cursor = start + replacement.chars().count();
        self.cursor_index_hint = Some(next_cursor);
        self.cursor_column_hint = (!next_text.contains('\n')).then_some(next_cursor);
    }

    /// Switches to `theme`; the text and cursor are kept.
    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme.clone();
        self.component.attr(
            Attribute::Borders,
            AttrValue::Borders(
                Borders::default()
                    .sides(BorderSides::NONE)
                    .color(theme.accent),
            ),
        );
        self.component
            .attr(Attribute::Style, AttrValue::Style(theme.primary_bold));
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(Self::cursor_style(&theme, self.cursor_visible)),
        );
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_LINE_STYLE),
            AttrValue::Style(theme.secondary),
        );
    }

    /// Whether the editor has the keyboard; an editor without it draws no cursor.
    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.component
            .attr(Attribute::Focus, AttrValue::Flag(focused));
    }

    fn set_cursor_visible(&mut self, visible: bool) {
        self.cursor_visible = visible;
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(Self::cursor_style(&self.theme, visible)),
        );
    }

    /// The blink is a pure function of clock time, so drawing more often does not change it.
    pub(crate) fn blink(&mut self) {
        let elapsed = (self.clock)().saturating_duration_since(self.blink_origin);
        let visible = (elapsed.as_millis() / BLINK_PERIOD.as_millis()).is_multiple_of(2);
        if visible != self.cursor_visible {
            self.set_cursor_visible(visible);
        }
    }

    /// Shows the cursor and restarts its blink, as after a picker selection.
    pub(crate) fn reset_cursor(&mut self) {
        self.blink_origin = (self.clock)();
        self.set_cursor_visible(true);
    }

    /// Draws the text in `area`, with no chrome and no error line.
    pub(crate) fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.component.view(frame, area);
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
        self.component.query(attr)
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if let (Attribute::Focus, AttrValue::Flag(focused)) = (&attr, &value) {
            self.focused = *focused;
        }
        self.component.attr(attr, value);
    }

    fn state(&self) -> State {
        self.component.state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        if let Some(added) = self.added_chars(&cmd)
            && !self.allow_insertion(added)
        {
            return CmdResult::NoChange;
        }
        let result = self.component.perform(cmd);
        if matches!(result, CmdResult::Changed(_)) {
            self.limit_error = !input_fits(&self.text());
        }
        result
    }
}
