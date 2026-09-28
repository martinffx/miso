use crate::agent::protocol::AgentEvent;
use crate::input_limits::{INPUT_LIMIT_ERROR, MAX_USER_INPUT_CHARS, input_fits};
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::{UiTheme, default_theme, resolve};
use tui_realm_textarea::{
    TEXTAREA_CMD_DEL_LINE_BY_END, TEXTAREA_CMD_DEL_LINE_BY_HEAD, TEXTAREA_CMD_DEL_NEXT_WORD,
    TEXTAREA_CMD_DEL_WORD, TEXTAREA_CMD_MOVE_WORD_BACK, TEXTAREA_CMD_MOVE_WORD_FORWARD,
    TEXTAREA_CMD_NEWLINE, TEXTAREA_CURSOR_LINE_STYLE, TEXTAREA_CURSOR_STYLE, TextArea,
};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, BorderSides, Borders, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Text};
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::{State, StateValue};

/// Actions the composer can perform in response to input events.
///
/// Separating the keybinding table from the execution logic makes the
/// composer easier to audit and test: the table is a pure function from
/// key events to actions, and `on()` only applies the resulting action.
#[derive(Debug, Clone, PartialEq)]
enum ComposerAction {
    Submit,
    Interrupt,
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
    CycleMode,
}

fn key_to_action(key: &KeyEvent) -> Option<ComposerAction> {
    let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let is_alt = key.modifiers.contains(KeyModifiers::ALT);
    let is_modified_enter = key
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);

    match key {
        KeyEvent {
            code: Key::Enter, ..
        } if is_modified_enter => Some(ComposerAction::Newline),
        KeyEvent {
            code: Key::Enter, ..
        } => Some(ComposerAction::Submit),
        KeyEvent {
            code: Key::Char('c' | 'C'),
            ..
        } if is_ctrl => Some(ComposerAction::Interrupt),
        KeyEvent {
            code: Key::Char('b' | 'B'),
            ..
        } if is_ctrl => Some(ComposerAction::Move(Direction::Left)),
        KeyEvent {
            code: Key::Char('f' | 'F'),
            ..
        } if is_ctrl => Some(ComposerAction::Move(Direction::Right)),
        KeyEvent {
            code: Key::Char('p' | 'P'),
            ..
        } if is_ctrl => Some(ComposerAction::Move(Direction::Up)),
        KeyEvent {
            code: Key::Char('n' | 'N'),
            ..
        } if is_ctrl => Some(ComposerAction::Move(Direction::Down)),
        KeyEvent {
            code: Key::Char('a' | 'A'),
            ..
        } if is_ctrl => Some(ComposerAction::GoTo(Position::Begin)),
        KeyEvent {
            code: Key::Char('e' | 'E'),
            ..
        } if is_ctrl => Some(ComposerAction::GoTo(Position::End)),
        KeyEvent {
            code: Key::Char('d' | 'D'),
            ..
        } if is_ctrl => Some(ComposerAction::Cancel),
        KeyEvent {
            code: Key::Char('k' | 'K'),
            ..
        } if is_ctrl => Some(ComposerAction::DelLineByEnd),
        KeyEvent {
            code: Key::Char('u' | 'U'),
            ..
        } if is_ctrl => Some(ComposerAction::DelLineByHead),
        KeyEvent {
            code: Key::Char('w' | 'W'),
            ..
        } if is_ctrl => Some(ComposerAction::DelWord),
        KeyEvent {
            code: Key::Backspace,
            ..
        } if is_alt => Some(ComposerAction::DelWord),
        KeyEvent {
            code: Key::Char('b' | 'B'),
            ..
        } if is_alt => Some(ComposerAction::MoveWordBack),
        KeyEvent {
            code: Key::Char('f' | 'F'),
            ..
        } if is_alt => Some(ComposerAction::MoveWordForward),
        KeyEvent {
            code: Key::Char('d' | 'D'),
            ..
        } if is_alt => Some(ComposerAction::DelNextWord),
        KeyEvent { code: Key::Esc, .. } => Some(ComposerAction::Interrupt),
        KeyEvent {
            code: Key::Backspace,
            ..
        } => Some(ComposerAction::Delete),
        KeyEvent {
            code: Key::Delete, ..
        } => Some(ComposerAction::Cancel),
        KeyEvent {
            code: Key::Left, ..
        } => Some(ComposerAction::Move(Direction::Left)),
        KeyEvent {
            code: Key::Right, ..
        } => Some(ComposerAction::Move(Direction::Right)),
        KeyEvent { code: Key::Up, .. } => Some(ComposerAction::Move(Direction::Up)),
        KeyEvent {
            code: Key::Down, ..
        } => Some(ComposerAction::Move(Direction::Down)),
        KeyEvent {
            code: Key::Home, ..
        } => Some(ComposerAction::GoTo(Position::Begin)),
        KeyEvent { code: Key::End, .. } => Some(ComposerAction::GoTo(Position::End)),
        KeyEvent { code: Key::Tab, .. } => Some(ComposerAction::Type('\t')),
        KeyEvent {
            code: Key::BackTab, ..
        } => Some(ComposerAction::CycleMode),
        KeyEvent {
            code: Key::Char(ch),
            ..
        } if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            Some(ComposerAction::Type(*ch))
        }
        _ => None,
    }
}

/// The composer's picker state: closed, showing a non-file picker (commands,
/// agents, help), or showing the file-reference picker. `Active` and `File`
/// are mutually exclusive, and only `File` reacts to backspace/typed
/// characters as picker-query edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PickerState {
    #[default]
    Inactive,
    Active,
    File,
}

impl PickerState {
    fn is_open(self) -> bool {
        self != PickerState::Inactive
    }

    fn is_file(self) -> bool {
        self == PickerState::File
    }
}

pub struct Composer {
    limit_error: bool,
    plain_text: bool,
    locked: bool,
    argument_hint: String,
    component: TextArea<'static>,
    theme: UiTheme,
    line_count: usize,
    picker: PickerState,
    cursor_column_hint: Option<usize>,
    cursor_index_hint: Option<usize>,
}

pub const COMPOSER_ARGUMENT_HINT_ATTR: &str = "miso.composer.argument_hint";
pub const COMPOSER_LOCKED_ATTR: &str = "miso.composer.locked";
pub const COMPOSER_TEXT_ATTR: &str = "miso.composer.text";
pub const COMPOSER_CMD_CLEAR: &str = "miso.composer.clear";
pub const COMPOSER_CMD_PICKER_ACTIVE: &str = "miso.composer.picker.active";
pub const COMPOSER_CMD_FILE_PICKER_ACTIVE: &str = "miso.composer.picker.file.active";
pub const COMPOSER_CMD_PICKER_INACTIVE: &str = "miso.composer.picker.inactive";
pub const COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR: &str =
    "miso.composer.file_reference.replacement";
pub const COMPOSER_THEME_ATTR: &str = "miso.composer.theme";

fn changed_text_cursor(previous: &str, current: &str) -> Option<usize> {
    let prefix = previous
        .chars()
        .zip(current.chars())
        .take_while(|(left, right)| left == right)
        .count();
    (previous != current).then_some(prefix)
}

fn move_cursor_vertically(text: &str, cursor: usize, direction: isize) -> Option<usize> {
    let lines = text.split('\n').collect::<Vec<_>>();
    let mut remaining = cursor;
    let (row, column) = lines.iter().enumerate().find_map(|(row, line)| {
        let line_len = line.chars().count();
        if remaining <= line_len {
            Some((row, remaining))
        } else {
            remaining = remaining.saturating_sub(line_len + 1);
            None
        }
    })?;
    let target_row = row.checked_add_signed(direction)?;
    let target = lines.get(target_row)?;
    let target_column = column.min(target.chars().count());
    Some(
        lines[..target_row]
            .iter()
            .map(|line| line.chars().count() + 1)
            .sum::<usize>()
            + target_column,
    )
}

fn move_cursor_by_word(text: &str, cursor: usize, forward: bool) -> usize {
    let chars = text.chars().collect::<Vec<_>>();
    if forward {
        let Some(first) = chars.get(cursor) else {
            return chars.len();
        };
        let mut previous_kind = word_kind(*first);
        chars
            .iter()
            .enumerate()
            .skip(cursor + 1)
            .find_map(|(index, ch)| {
                let current_kind = word_kind(*ch);
                let found = (current_kind != WordKind::Space && current_kind != previous_kind)
                    .then_some(index);
                previous_kind = current_kind;
                found
            })
            .unwrap_or(chars.len())
    } else {
        let mut index = cursor.min(chars.len());
        while index > 0 && word_kind(chars[index - 1]) == WordKind::Space {
            index -= 1;
        }
        let Some(first) = index.checked_sub(1).and_then(|index| chars.get(index)) else {
            return 0;
        };
        let kind = word_kind(*first);
        while index > 0 && word_kind(chars[index - 1]) == kind {
            index -= 1;
        }
        index
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Space,
    Punct,
    Other,
}

fn word_kind(ch: char) -> WordKind {
    if ch.is_whitespace() {
        WordKind::Space
    } else if ch != '_' && ch.is_ascii_punctuation() {
        WordKind::Punct
    } else {
        WordKind::Other
    }
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    pub fn new() -> Self {
        Self::with_theme(default_theme())
    }

    pub fn with_theme(theme: UiTheme) -> Self {
        Self {
            limit_error: false,
            plain_text: false,
            locked: false,
            argument_hint: String::new(),
            component: Self::textarea(theme.clone()),
            theme,
            line_count: 1,
            picker: PickerState::Inactive,
            cursor_column_hint: Some(0),
            cursor_index_hint: Some(0),
        }
    }

    pub(super) fn note_editor(theme: UiTheme) -> Self {
        let mut editor = Self::with_theme(theme);
        editor.plain_text = true;
        editor
    }

    fn allow_insertion(&mut self, added: usize) -> bool {
        let fits =
            self.current_text().chars().count().saturating_add(added) <= MAX_USER_INPUT_CHARS;
        self.limit_error = !fits;
        fits
    }

    fn command_added_chars(&self, cmd: &Cmd) -> Option<usize> {
        match cmd {
            Cmd::Type('\t') => {
                let text = self.current_text();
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

    fn textarea(theme: UiTheme) -> TextArea<'static> {
        TextArea::default()
            .borders(Borders::default().sides(BorderSides::NONE))
            .layout_margin(0)
            .style(theme.primary_bold)
            .cursor_style(theme.accent_bold.reversed())
            .cursor_line_style(theme.secondary)
            .tab_length(4)
    }

    pub fn text_from_state(state: State) -> Option<String> {
        let State::Vec(lines) = state else {
            return None;
        };

        Some(
            lines
                .into_iter()
                .map(|line| match line {
                    StateValue::String(line) => line,
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    pub fn line_count_from_state(state: State) -> Option<usize> {
        let State::Vec(lines) = state else {
            return None;
        };

        Some(lines.len())
    }

    pub fn clear(&mut self) {
        self.argument_hint.clear();
        self.limit_error = false;
        self.component = Self::textarea(self.theme.clone());
        self.line_count = 1;
        self.cursor_column_hint = Some(0);
        self.cursor_index_hint = Some(0);
    }

    fn replace_active_file_reference_token(&mut self, path: &str) {
        let text = self.current_text();
        let chars = text.chars().collect::<Vec<_>>();
        let cursor = self
            .cursor_index_hint
            .or(self.cursor_column_hint)
            .unwrap_or(chars.len())
            .min(chars.len());
        let Some(token_start) = chars[..cursor]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, ch)| {
                (*ch == '@' && (index == 0 || chars[index - 1].is_whitespace())).then_some(index)
            })
        else {
            return;
        };

        if chars.get(token_start) != Some(&'@') {
            return;
        }

        let replacement = Self::format_file_reference_token(path);
        let suffix_len = chars.len().saturating_sub(cursor);
        let prefix = chars[..token_start].iter().collect::<String>();
        let suffix = chars[cursor..].iter().collect::<String>();
        let next_text = format!("{prefix}{replacement} {suffix}");
        if !input_fits(&next_text) && next_text.chars().count() >= chars.len() {
            self.limit_error = true;
            return;
        }
        self.limit_error = !input_fits(&next_text);

        self.component = Self::textarea(self.theme.clone());
        self.component.paste(&next_text);
        for _ in 0..suffix_len {
            let _ = self.component.perform(Cmd::Move(Direction::Left));
        }
        self.line_count = Self::line_count_from_state(self.state()).unwrap_or(self.line_count());

        let next_cursor = token_start + replacement.chars().count() + 1;
        self.cursor_index_hint = Some(next_cursor);
        if next_text.contains('\n') {
            self.cursor_column_hint = None;
        } else {
            self.cursor_column_hint = Some(next_cursor);
        }
    }

    fn format_file_reference_token(path: &str) -> String {
        if path.chars().any(|character| {
            character.is_whitespace()
                || matches!(character, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
        }) && !path.contains('"')
        {
            format!("@\"{path}\"")
        } else {
            format!("@{path}")
        }
    }

    fn apply_theme(&mut self, theme: UiTheme) {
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
            AttrValue::Style(theme.accent_bold.reversed()),
        );
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_LINE_STYLE),
            AttrValue::Style(theme.secondary),
        );
    }

    fn current_text(&self) -> String {
        Self::text_from_state(self.state()).unwrap_or_default()
    }

    fn is_at_start_position(&self) -> bool {
        matches!(self.cursor_column_hint, Some(0)) && !self.current_text().contains('\n')
    }

    fn is_at_file_reference_trigger_position(&self) -> bool {
        let text = self.current_text();
        if text.is_empty() {
            return true;
        }

        let chars = text.chars().collect::<Vec<_>>();
        let Some(cursor_hint) = self.cursor_index_hint.or(self.cursor_column_hint) else {
            return chars.last().is_some_and(|ch| *ch == '\n');
        };
        let cursor = cursor_hint.min(chars.len());
        cursor == 0
            || chars
                .get(cursor.saturating_sub(1))
                .is_some_and(|ch| ch.is_whitespace())
    }

    fn char_before_cursor(&self) -> Option<char> {
        let text = self.current_text();
        let chars = text.chars().collect::<Vec<_>>();
        let cursor_hint = self.cursor_index_hint.or(self.cursor_column_hint)?;
        let cursor = cursor_hint.min(chars.len());
        cursor
            .checked_sub(1)
            .and_then(|index| chars.get(index))
            .copied()
    }

    fn update_cursor_hint_after_paste(&mut self, previous_text: &str, inserted_text: &str) {
        let current_text = self.current_text();
        self.cursor_index_hint = self.cursor_index_hint.map(|cursor| {
            cursor
                .saturating_add(inserted_text.chars().count())
                .min(current_text.chars().count())
        });

        if previous_text.contains('\n')
            || current_text.contains('\n')
            || inserted_text.contains('\n')
        {
            self.cursor_column_hint = None;
            return;
        }

        self.cursor_column_hint = self.cursor_column_hint.map(|cursor| {
            cursor
                .saturating_add(inserted_text.chars().count())
                .min(current_text.chars().count())
        });
    }

    fn update_cursor_hint(&mut self, action: &ComposerAction, previous_text: &str) {
        let current_text = self.current_text();
        let current_len = current_text.chars().count();
        let previous_cursor = self.cursor_index_hint;
        self.cursor_index_hint = match action {
            ComposerAction::GoTo(Position::Begin) => previous_cursor.map(|cursor| {
                previous_text
                    .chars()
                    .take(cursor)
                    .enumerate()
                    .filter_map(|(i, ch)| (ch == '\n').then_some(i + 1))
                    .last()
                    .unwrap_or(0)
            }),
            ComposerAction::GoTo(Position::End) => previous_cursor.map(|cursor| {
                cursor
                    + previous_text
                        .chars()
                        .skip(cursor)
                        .take_while(|ch| *ch != '\n')
                        .count()
            }),
            ComposerAction::GoTo(Position::At(_)) => None,
            ComposerAction::Type(_) | ComposerAction::Newline => {
                self.cursor_index_hint.map(|cursor| {
                    cursor
                        .saturating_add(current_len.saturating_sub(previous_text.chars().count()))
                        .min(current_len)
                })
            }
            ComposerAction::Move(Direction::Left) => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_sub(1)),
            ComposerAction::Move(Direction::Right) => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Delete => self
                .cursor_index_hint
                .map(|cursor| cursor.saturating_sub(1).min(current_len)),
            ComposerAction::Cancel | ComposerAction::DelLineByEnd => {
                self.cursor_index_hint.map(|cursor| cursor.min(current_len))
            }
            ComposerAction::DelLineByHead => previous_cursor.map(|cursor| {
                cursor.saturating_sub(previous_text.chars().count().saturating_sub(current_len))
            }),
            ComposerAction::Move(Direction::Up) => previous_cursor.and_then(|cursor| {
                move_cursor_vertically(previous_text, cursor, -1).or(Some(cursor))
            }),
            ComposerAction::Move(Direction::Down) => previous_cursor.and_then(|cursor| {
                move_cursor_vertically(previous_text, cursor, 1).or(Some(cursor))
            }),
            ComposerAction::DelWord => changed_text_cursor(previous_text, &current_text),
            ComposerAction::DelNextWord => previous_cursor.map(|cursor| cursor.min(current_len)),
            ComposerAction::MoveWordBack => {
                previous_cursor.map(|cursor| move_cursor_by_word(previous_text, cursor, false))
            }
            ComposerAction::MoveWordForward => {
                previous_cursor.map(|cursor| move_cursor_by_word(previous_text, cursor, true))
            }
            ComposerAction::Submit | ComposerAction::Interrupt | ComposerAction::CycleMode => {
                self.cursor_index_hint
            }
        };

        if previous_text.contains('\n') || current_text.contains('\n') {
            self.cursor_column_hint = None;
            return;
        }

        self.cursor_column_hint = match action {
            ComposerAction::GoTo(Position::Begin) => Some(0),
            ComposerAction::GoTo(Position::End) => Some(current_len),
            ComposerAction::GoTo(Position::At(_)) => None,
            ComposerAction::Type(_) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Move(Direction::Left) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_sub(1)),
            ComposerAction::Move(Direction::Right) => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_add(1).min(current_len)),
            ComposerAction::Delete => self
                .cursor_column_hint
                .map(|cursor| cursor.saturating_sub(1).min(current_len)),
            ComposerAction::Cancel | ComposerAction::DelLineByEnd => self
                .cursor_column_hint
                .map(|cursor| cursor.min(current_len)),
            ComposerAction::DelLineByHead => Some(0),
            ComposerAction::Newline => None,
            ComposerAction::Move(Direction::Up)
            | ComposerAction::Move(Direction::Down)
            | ComposerAction::DelWord
            | ComposerAction::DelNextWord
            | ComposerAction::MoveWordBack
            | ComposerAction::MoveWordForward => self.cursor_index_hint,
            ComposerAction::Submit | ComposerAction::Interrupt | ComposerAction::CycleMode => {
                self.cursor_column_hint
            }
        };
    }

    fn line_count(&self) -> usize {
        self.line_count.max(1)
    }

    fn submit(&mut self) -> Option<UiMsg> {
        let text = match self.perform(Cmd::Submit) {
            CmdResult::Submit(state) => Self::text_from_state(state).unwrap_or_default(),
            _ => return None,
        };
        if text.trim().is_empty() {
            return None;
        }
        if !input_fits(&text) {
            self.limit_error = true;
            return Some(UiMsg::Redraw);
        }
        // Clearing is owned by the model after accepting the submit.
        Some(UiMsg::SubmitComposer(text))
    }

    fn changed_msg(&mut self, result: CmdResult) -> Option<UiMsg> {
        match result {
            CmdResult::Changed(state) => {
                self.line_count = Self::line_count_from_state(state).unwrap_or(self.line_count());
                Some(UiMsg::ComposerChanged(self.line_count()))
            }
            CmdResult::Visual => Some(UiMsg::ComposerChanged(self.line_count())),
            _ => None,
        }
    }

    fn picker_msg(&self, key: &KeyEvent) -> Option<UiMsg> {
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key {
            KeyEvent {
                code: Key::Char('c' | 'C'),
                ..
            } if is_ctrl => Some(UiMsg::PickerClose),
            KeyEvent {
                code: Key::Enter, ..
            } => Some(UiMsg::PickerSelect),
            KeyEvent { code: Key::Esc, .. } => Some(UiMsg::PickerClose),
            KeyEvent { code: Key::Up, .. } => Some(UiMsg::PickerMovePrevious),
            KeyEvent {
                code: Key::Char('p' | 'P'),
                ..
            } if is_ctrl => Some(UiMsg::PickerMovePrevious),
            KeyEvent {
                code: Key::Down, ..
            } => Some(UiMsg::PickerMoveNext),
            KeyEvent {
                code: Key::Char('n' | 'N'),
                ..
            } if is_ctrl => Some(UiMsg::PickerMoveNext),
            KeyEvent {
                code: Key::Backspace,
                ..
            } => Some(UiMsg::PickerBackspace),
            KeyEvent {
                code: Key::Char(ch),
                ..
            } if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                Some(UiMsg::PickerAppend(*ch))
            }
            _ => None,
        }
    }
}

impl Component for Composer {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.height == 0 || area.width == 0 {
            return;
        }

        if self.plain_text {
            let mut editor_area = area;
            if self.limit_error {
                editor_area.height = editor_area.height.saturating_sub(1);
                frame.render_widget(
                    Paragraph::new(INPUT_LIMIT_ERROR).style(self.theme.secondary),
                    Rect::new(area.x, area.bottom() - 1, area.width, 1),
                );
            }
            if editor_area.height > 0 {
                self.component.view(frame, editor_area);
            }
            return;
        }

        let separator = "─".repeat(usize::from(area.width));
        frame.render_widget(
            Paragraph::new(separator.as_str()).style(self.theme.secondary),
            Rect::new(area.x, area.y, area.width, 1),
        );

        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(if self.limit_error {
                    INPUT_LIMIT_ERROR.to_string()
                } else if self.argument_hint.is_empty() {
                    separator
                } else {
                    format!("─ {} ", self.argument_hint)
                })
                .style(self.theme.secondary),
                Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
            );
        }

        let content_height = area.height.saturating_sub(2);
        if content_height == 0 {
            return;
        }

        let gutter_lines = std::iter::once(Line::styled("> ", self.theme.accent_bold))
            .chain(std::iter::repeat_n(
                Line::styled("  ", Style::default()),
                usize::from(content_height.saturating_sub(1)),
            ))
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(Text::from(gutter_lines)),
            Rect::new(area.x, area.y + 1, area.width.min(2), content_height),
        );

        self.component.view(
            frame,
            Rect::new(
                area.x.saturating_add(2),
                area.y + 1,
                area.width.saturating_sub(2),
                content_height,
            ),
        );
    }

    fn query<'a>(&'a self, attr: Attribute) -> Option<QueryResult<'a>> {
        self.component.query(attr)
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Custom(COMPOSER_ARGUMENT_HINT_ATTR) {
            if let AttrValue::String(hint) = value {
                self.argument_hint = sanitize_terminal_text(&hint).replace(['\n', '\r'], " ");
            }
            return;
        }
        if attr == Attribute::Custom(COMPOSER_LOCKED_ATTR) {
            if let AttrValue::Flag(locked) = value {
                self.locked = locked;
            }
            return;
        }
        if attr == Attribute::Custom(COMPOSER_TEXT_ATTR) {
            if let AttrValue::String(text) = value {
                self.clear();
                self.component.paste(&text);
                self.line_count = Self::line_count_from_state(self.state()).unwrap_or(1);
                self.cursor_index_hint = Some(text.chars().count());
                self.cursor_column_hint =
                    Some(text.rsplit('\n').next().unwrap_or_default().chars().count());
                self.limit_error = !input_fits(&text);
            }
            return;
        }
        if self.locked && attr == Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR) {
            return;
        }

        if attr == Attribute::Custom(COMPOSER_THEME_ATTR)
            && let AttrValue::String(theme_name) = value
        {
            self.apply_theme(resolve(&theme_name));
            return;
        }

        if attr == Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR)
            && let AttrValue::String(path) = value
        {
            self.replace_active_file_reference_token(&path);
            return;
        }

        self.component.attr(attr, value);
    }

    fn state(&self) -> State {
        self.component.state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        if cmd == Cmd::Custom(COMPOSER_CMD_CLEAR) {
            self.clear();
            return CmdResult::Changed(self.state());
        }

        if cmd == Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE) {
            self.picker = PickerState::Active;
            return CmdResult::Changed(self.state());
        }

        if cmd == Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE) {
            self.picker = PickerState::File;
            return CmdResult::Changed(self.state());
        }

        if cmd == Cmd::Custom(COMPOSER_CMD_PICKER_INACTIVE) {
            self.picker = PickerState::Inactive;
            return CmdResult::Changed(self.state());
        }

        if let Some(added) = self.command_added_chars(&cmd)
            && !self.allow_insertion(added)
        {
            return CmdResult::NoChange;
        }
        let result = self.component.perform(cmd);
        if matches!(result, CmdResult::Changed(_)) {
            self.limit_error = !input_fits(&self.current_text());
        }
        result
    }
}

impl AppComponent<UiMsg, AgentEvent> for Composer {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        if self.locked {
            return ev.as_keyboard().and_then(key_to_action).and_then(|action| {
                matches!(action, ComposerAction::Interrupt).then_some(UiMsg::Interrupt)
            });
        }

        if let Event::Paste(text) = ev {
            let sanitized = sanitize_terminal_text(text);
            if !self.allow_insertion(sanitized.chars().count()) {
                return Some(UiMsg::Redraw);
            }
            let previous_text = self.current_text();
            self.component.paste(&sanitized);
            self.update_cursor_hint_after_paste(&previous_text, &sanitized);
            self.line_count =
                Self::line_count_from_state(self.state()).unwrap_or(self.line_count());
            if self.picker.is_file() {
                return Some(UiMsg::FilePickerPaste {
                    text: sanitized,
                    line_count: self.line_count(),
                });
            }
            return Some(UiMsg::ComposerChanged(self.line_count()));
        }

        let key = ev.as_keyboard()?;
        if !self.picker.is_open()
            && self.current_text().is_empty()
            && key.code == Key::Down
            && key.modifiers.is_empty()
        {
            return Some(UiMsg::OpenPicker(PickerKind::Agents));
        }
        let added = match key_to_action(key) {
            Some(ComposerAction::Type(ch)) => self.command_added_chars(&Cmd::Type(ch)),
            Some(ComposerAction::Newline) => Some(1),
            _ => None,
        };
        if let Some(added) = added
            && !self.allow_insertion(added)
        {
            return Some(UiMsg::Redraw);
        }
        if self.picker.is_open() {
            let is_modified_enter = matches!(key.code, Key::Enter)
                && key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
            if is_modified_enter {
                let previous_text = self.current_text();
                let action = ComposerAction::Newline;
                let result = self.perform(Cmd::Custom(TEXTAREA_CMD_NEWLINE));
                self.update_cursor_hint(&action, &previous_text);
                return self.changed_msg(result);
            }

            if self.picker.is_file() {
                match key {
                    KeyEvent {
                        code: Key::Backspace,
                        ..
                    } => {
                        let deleted_char = self.char_before_cursor();
                        let previous_text = self.current_text();
                        let action = ComposerAction::Delete;
                        let result = self.perform(Cmd::Delete);
                        let _ = self.changed_msg(result);
                        self.update_cursor_hint(&action, &previous_text);
                        tracing::debug!(
                            target: "miso::file_reference",
                            trigger_removed = deleted_char == Some('@'),
                            query_changed = deleted_char
                                .is_some_and(|ch| ch != '@' && ch != '\n' && ch != '\r'),
                            "[DEBUG-file-ref] composer file picker backspace"
                        );
                        return Some(UiMsg::FilePickerBackspace {
                            line_count: self.line_count(),
                            trigger_removed: deleted_char == Some('@'),
                            query_changed: deleted_char
                                .is_some_and(|ch| ch != '@' && ch != '\n' && ch != '\r'),
                        });
                    }
                    KeyEvent {
                        code: Key::Char(ch),
                        ..
                    } if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                        let action = ComposerAction::Type(*ch);
                        let previous_text = self.current_text();
                        let result = self.perform(Cmd::Type(*ch));
                        let _ = self.changed_msg(result);
                        self.update_cursor_hint(&action, &previous_text);
                        tracing::debug!(
                            target: "miso::file_reference",
                            "[DEBUG-file-ref] composer file picker char"
                        );
                        return Some(UiMsg::FilePickerAppend {
                            ch: *ch,
                            line_count: self.line_count(),
                        });
                    }
                    _ => {}
                }
            }

            return self.picker_msg(key);
        }

        if !self.plain_text
            && matches!(key.code, Key::Char('t' | 'T'))
            && key.modifiers == KeyModifiers::CONTROL
        {
            return Some(UiMsg::ToggleTodos);
        }
        if !self.plain_text && key.modifiers.is_empty() {
            match key.code {
                Key::PageUp => return Some(UiMsg::PageTodos(false)),
                Key::PageDown => return Some(UiMsg::PageTodos(true)),
                _ => {}
            }
        }

        if !self.plain_text
            && matches!(key.code, Key::Char('/'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && (self.current_text().is_empty() || self.is_at_start_position())
        {
            return Some(UiMsg::OpenPicker(PickerKind::Commands));
        }

        if !self.plain_text
            && matches!(key.code, Key::Char('?'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.current_text().is_empty()
        {
            return Some(UiMsg::OpenPicker(PickerKind::Help));
        }

        if !self.plain_text
            && matches!(key.code, Key::Char('@'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.is_at_file_reference_trigger_position()
        {
            let action = ComposerAction::Type('@');
            let previous_text = self.current_text();
            let result = self.perform(Cmd::Type('@'));
            let _ = self.changed_msg(result);
            self.update_cursor_hint(&action, &previous_text);
            tracing::debug!(
                target: "miso::file_reference",
                "[DEBUG-file-ref] composer opened file picker trigger"
            );
            return Some(UiMsg::OpenPicker(PickerKind::Files));
        }

        let action = key_to_action(key)?;
        let previous_text = self.current_text();

        let result = match action {
            ComposerAction::Submit => return self.submit(),
            ComposerAction::Interrupt => return Some(UiMsg::Interrupt),
            ComposerAction::Type(ch) => self.perform(Cmd::Type(ch)),
            ComposerAction::Move(dir) => self.perform(Cmd::Move(dir)),
            ComposerAction::GoTo(pos) => self.perform(Cmd::GoTo(pos)),
            ComposerAction::Delete => self.perform(Cmd::Delete),
            ComposerAction::Cancel => self.perform(Cmd::Cancel),
            ComposerAction::Newline => self.perform(Cmd::Custom(TEXTAREA_CMD_NEWLINE)),
            ComposerAction::DelLineByEnd => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_END)),
            ComposerAction::DelLineByHead => {
                self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_LINE_BY_HEAD))
            }
            ComposerAction::DelWord => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_WORD)),
            ComposerAction::DelNextWord => self.perform(Cmd::Custom(TEXTAREA_CMD_DEL_NEXT_WORD)),
            ComposerAction::MoveWordBack => self.perform(Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_BACK)),
            ComposerAction::MoveWordForward => {
                self.perform(Cmd::Custom(TEXTAREA_CMD_MOVE_WORD_FORWARD))
            }
            ComposerAction::CycleMode => return Some(UiMsg::CycleMode),
        };

        self.update_cursor_hint(&action, &previous_text);

        self.changed_msg(result)
    }
}

#[cfg(test)]
mod tests;
