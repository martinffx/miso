use crate::input_limits::{INPUT_LIMIT_ERROR, MAX_USER_INPUT_CHARS, input_fits};
use crate::ui::realm::components::prompt::{Clock, system_clock};
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::types::{InterruptSource, UiMsg};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::{UiTheme, default_theme, resolve};
use crate::ui::views::text::sanitize_terminal_text;
use std::time::{Duration, Instant};
use tui_realm_textarea::{
    TEXTAREA_CMD_DEL_LINE_BY_END, TEXTAREA_CMD_DEL_LINE_BY_HEAD, TEXTAREA_CMD_DEL_NEXT_WORD,
    TEXTAREA_CMD_DEL_WORD, TEXTAREA_CMD_MOVE_WORD_BACK, TEXTAREA_CMD_MOVE_WORD_FORWARD,
    TEXTAREA_CMD_NEWLINE, TEXTAREA_CURSOR_LINE_STYLE, TEXTAREA_CURSOR_STYLE, TextArea,
};
use tuirealm::command::{Cmd, CmdResult, Direction, Position};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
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
    Interrupt(InterruptSource),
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
        } if is_ctrl => Some(ComposerAction::Interrupt(InterruptSource::CtrlC)),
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
        KeyEvent { code: Key::Esc, .. } => Some(ComposerAction::Interrupt(InterruptSource::Esc)),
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

/// How the composer routes keys: no picker open, a non-file picker open (commands, agents, help),
/// or the file-reference picker open. Only `Files` reacts to backspace and typed characters as
/// picker-query edits. The composer does not hold this: it reads it from whoever owns the open
/// picker, as keys arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerRoute {
    #[default]
    Closed,
    Open,
    Files,
}

impl PickerRoute {
    fn is_open(self) -> bool {
        self != PickerRoute::Closed
    }

    fn is_file(self) -> bool {
        self == PickerRoute::Files
    }
}

/// The cursor flips this often, counted on the clock from when it was last shown steady.
const BLINK_PERIOD: Duration = Duration::from_millis(500);

pub struct Composer {
    clock: Clock,
    /// When the cursor was last shown steady; it is shown for the first period and flips each one.
    blink_origin: Instant,
    cursor_visible: bool,
    limit_error: bool,
    plain_text: bool,
    locked: bool,
    argument_hint: String,
    component: TextArea<'static>,
    theme: UiTheme,
    line_count: usize,
    /// Reads the open picker's route from its owner.
    picker_route: Box<dyn Fn() -> PickerRoute>,
    /// The stores its Checklist keys act on: the Session's todos and the UI Store's requests.
    checklist: Option<(Shared<AgentStore>, Shared<UiStore>)>,
    cursor_column_hint: Option<usize>,
    cursor_index_hint: Option<usize>,
}

/// Replaces the text of a plain-text note editor (the Prompt Panel's), which has no typed handle.
pub const COMPOSER_TEXT_ATTR: &str = "miso.composer.text";

/// The mounted component: the Composer on screen. The Model keeps the other end of the shared
/// handle and drives the Composer through its typed methods; the application only draws it and
/// feeds it events.
pub(crate) struct ComposerMount(pub(crate) Shared<Composer>);

impl Component for ComposerMount {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.0.borrow_mut().view(frame, area);
    }

    fn query<'a>(&'a self, attr: Attribute) -> Option<QueryResult<'a>> {
        self.0
            .borrow()
            .query(attr)
            .map(|found| QueryResult::Owned(found.into_attr()))
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        self.0.borrow_mut().attr(attr, value);
    }

    fn state(&self) -> State {
        self.0.borrow().state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        self.0.borrow_mut().perform(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for ComposerMount {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        self.0.borrow_mut().on(ev)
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
        let clock = system_clock();
        Self {
            blink_origin: clock(),
            clock,
            cursor_visible: true,
            limit_error: false,
            plain_text: false,
            locked: false,
            argument_hint: String::new(),
            component: Self::textarea(theme.clone(), true),
            theme,
            line_count: 1,
            picker_route: Box::new(|| PickerRoute::Closed),
            checklist: None,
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

    fn cursor_style(theme: &UiTheme, visible: bool) -> Style {
        if visible {
            theme.accent_bold.reversed()
        } else {
            Style::default()
        }
    }

    fn textarea(theme: UiTheme, cursor_visible: bool) -> TextArea<'static> {
        TextArea::default()
            .borders(Borders::default().sides(BorderSides::NONE))
            .layout_margin(0)
            .style(theme.primary_bold)
            .cursor_style(Self::cursor_style(&theme, cursor_visible))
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

    pub(crate) fn clear(&mut self) {
        self.argument_hint.clear();
        self.limit_error = false;
        self.component = Self::textarea(self.theme.clone(), self.cursor_visible);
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

        self.component = Self::textarea(self.theme.clone(), self.cursor_visible);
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
            AttrValue::Style(Self::cursor_style(&theme, self.cursor_visible)),
        );
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_LINE_STYLE),
            AttrValue::Style(theme.secondary),
        );
    }

    fn set_cursor_visible(&mut self, visible: bool) {
        self.cursor_visible = visible;
        self.component.attr(
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(Self::cursor_style(&self.theme, visible)),
        );
    }

    /// The blink is a pure function of clock time, so drawing more often does not change it.
    fn blink(&mut self) {
        let elapsed = (self.clock)().saturating_duration_since(self.blink_origin);
        let visible = (elapsed.as_millis() / BLINK_PERIOD.as_millis()).is_multiple_of(2);
        if visible != self.cursor_visible {
            self.set_cursor_visible(visible);
        }
    }

    /// Reads time from `clock` instead of the wall clock.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.blink_origin = clock();
        self.clock = clock;
        self
    }

    /// Reads whether a picker is open, and which, from `route` instead of assuming none is.
    pub(crate) fn with_picker_route(mut self, route: impl Fn() -> PickerRoute + 'static) -> Self {
        self.picker_route = Box::new(route);
        self
    }

    /// Sends Ctrl-T, PgUp and PgDn to the Checklist through the UI Store, which `ui` is.
    pub(crate) fn with_checklist(mut self, agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        self.checklist = Some((agent, ui));
        self
    }

    /// A Checklist key: Ctrl-T toggles it, but only when there are todos; a page is the UI
    /// Store's to ignore while the Checklist is compact. Returns whether the key was one.
    fn checklist_key(&self, key: &KeyEvent) -> bool {
        let action = match key {
            KeyEvent {
                code: Key::Char('t' | 'T'),
                modifiers: KeyModifiers::CONTROL,
            } => None,
            KeyEvent {
                code: Key::PageUp,
                modifiers,
            } if modifiers.is_empty() => Some(UiAction::PageChecklist { down: false }),
            KeyEvent {
                code: Key::PageDown,
                modifiers,
            } if modifiers.is_empty() => Some(UiAction::PageChecklist { down: true }),
            _ => return false,
        };
        if let Some((agent, ui)) = &self.checklist {
            match action {
                Some(page) => ui.borrow_mut().dispatch(page),
                None => {
                    if agent
                        .borrow()
                        .select(|session| !session.todos().is_empty())
                        .unwrap_or(false)
                    {
                        ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
                    }
                }
            }
        }
        true
    }

    fn current_text(&self) -> String {
        Self::text_from_state(self.state()).unwrap_or_default()
    }

    /// Lines in the draft, never fewer than one.
    pub(crate) fn line_count(&self) -> usize {
        self.line_count.max(1)
    }

    /// The draft.
    pub(crate) fn text(&self) -> String {
        self.current_text()
    }

    /// Locks the Composer: it drops every key but an interrupt, and refuses a File Reference.
    pub(crate) fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    /// Shows the hint for a Skill's arguments in the footer rule; empty hides it.
    pub(crate) fn set_argument_hint(&mut self, hint: &str) {
        self.argument_hint = sanitize_terminal_text(hint).replace(['\n', '\r'], " ");
    }

    /// Replaces the draft and puts the cursor at char offset `cursor`.
    pub(crate) fn write(&mut self, text: &str, cursor: usize) {
        self.set_text_with_cursor(text, cursor);
    }

    /// Switches to the named theme.
    pub(crate) fn set_theme_named(&mut self, name: &str) {
        self.apply_theme(resolve(name));
    }

    /// Replaces the `@` token at the cursor with `path`; a locked Composer ignores it.
    pub(crate) fn insert_file_reference(&mut self, path: &str) {
        if !self.locked {
            self.replace_active_file_reference_token(path);
        }
    }

    /// Shows the cursor and restarts its blink, as after a picker selection.
    pub(crate) fn reset_cursor(&mut self) {
        self.blink_origin = (self.clock)();
        self.set_cursor_visible(true);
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
            return None;
        }
        // Clearing is owned by the model after accepting the submit.
        Some(UiMsg::SubmitComposer(text))
    }

    fn changed_msg(&mut self, result: CmdResult) -> Option<UiMsg> {
        match result {
            CmdResult::Changed(state) => {
                self.line_count = Self::line_count_from_state(state).unwrap_or(self.line_count());
                Some(UiMsg::ComposerChanged)
            }
            CmdResult::Visual => Some(UiMsg::ComposerChanged),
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
        self.blink();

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
        self.component.attr(attr, value);
    }

    fn state(&self) -> State {
        self.component.state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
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

impl AppComponent<UiMsg, NoUserEvent> for Composer {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        let picker = (self.picker_route)();
        if self.locked {
            return ev
                .as_keyboard()
                .and_then(key_to_action)
                .and_then(|action| match action {
                    ComposerAction::Interrupt(source) => Some(UiMsg::Interrupt(source)),
                    _ => None,
                });
        }

        if let Event::Paste(text) = ev {
            // The Command Picker rebuilds the Composer from its own draft and a Modal hides
            // it, so a paste there would be wiped or land unseen.
            if picker.is_open() && !picker.is_file() {
                return None;
            }
            let sanitized = sanitize_terminal_text(text);
            if !self.allow_insertion(sanitized.chars().count()) {
                return None;
            }
            let previous_text = self.current_text();
            self.component.paste(&sanitized);
            self.update_cursor_hint_after_paste(&previous_text, &sanitized);
            self.line_count =
                Self::line_count_from_state(self.state()).unwrap_or(self.line_count());
            if picker.is_file() {
                return Some(UiMsg::FilePickerPaste { text: sanitized });
            }
            return Some(UiMsg::ComposerChanged);
        }

        let key = ev.as_keyboard()?;
        if !picker.is_open()
            && !self.plain_text
            && let Some(intent) = self.history_intent(key)
        {
            return Some(intent);
        }
        let added = match key_to_action(key) {
            Some(ComposerAction::Type(ch)) => self.command_added_chars(&Cmd::Type(ch)),
            Some(ComposerAction::Newline) => Some(1),
            _ => None,
        };
        if let Some(added) = added
            && !self.allow_insertion(added)
        {
            return None;
        }
        if picker.is_open() {
            let is_modified_enter = matches!(key.code, Key::Enter)
                && key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
            if is_modified_enter && !picker.is_file() {
                return None;
            }
            if is_modified_enter {
                let previous_text = self.current_text();
                let action = ComposerAction::Newline;
                let result = self.perform(Cmd::Custom(TEXTAREA_CMD_NEWLINE));
                self.update_cursor_hint(&action, &previous_text);
                return self.changed_msg(result);
            }

            if picker.is_file() {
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
                        return Some(UiMsg::FilePickerBackspace {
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
                        return Some(UiMsg::FilePickerAppend { ch: *ch });
                    }
                    _ => {}
                }
            }

            return self.picker_msg(key);
        }

        if !self.plain_text && self.checklist_key(key) {
            return None;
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
            return Some(UiMsg::OpenPicker(PickerKind::Files));
        }

        let action = key_to_action(key)?;
        let previous_text = self.current_text();

        let result = match action {
            ComposerAction::Submit => return self.submit(),
            ComposerAction::Interrupt(source) => return Some(UiMsg::Interrupt(source)),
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

impl Composer {
    /// The history intent for an Up or Down that would leave the draft.
    /// Only plain Down carries the Agents shortcut; Ctrl+N does not.
    pub(super) fn history_intent(&self, key: &KeyEvent) -> Option<UiMsg> {
        let bare_arrow = matches!(key.code, Key::Up | Key::Down) && key.modifiers.is_empty();
        let ctrl_letter =
            matches!(key.code, Key::Char(_)) && key.modifiers == KeyModifiers::CONTROL;
        if !bare_arrow && !ctrl_letter {
            return None;
        }
        match key_to_action(key)? {
            ComposerAction::Move(Direction::Up) => {
                self.is_at_vertical_edge(-1).then_some(UiMsg::HistoryOlder)
            }
            ComposerAction::Move(Direction::Down) => {
                self.is_at_vertical_edge(1).then_some(UiMsg::HistoryNewer {
                    agents_shortcut: key.code == Key::Down && key.modifiers.is_empty(),
                })
            }
            _ => None,
        }
    }
}

mod cursor;

#[cfg(test)]
mod tests;
