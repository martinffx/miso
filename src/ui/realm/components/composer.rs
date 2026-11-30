use crate::input_limits::{INPUT_LIMIT_ERROR, input_fits};
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::components::text_editor::{EditAction, TextEditor};
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::types::{InterruptSource, UiMsg};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::{UiTheme, default_theme, resolve};
use crate::ui::views::text::sanitize_terminal_text;
use tuirealm::command::{Cmd, CmdResult, Direction};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Text};
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;

/// Actions the composer can perform in response to input events.
///
/// Separating the keybinding table from the execution logic makes the
/// composer easier to audit and test: the table is a pure function from
/// key events to actions, and `on()` only applies the resulting action.
#[derive(Debug, Clone, PartialEq)]
enum ComposerAction {
    Submit,
    Interrupt(InterruptSource),
    CycleMode,
    Edit(EditAction),
}

fn key_to_action(key: &KeyEvent) -> Option<ComposerAction> {
    let is_modified_enter = key
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);

    match key {
        KeyEvent {
            code: Key::Enter, ..
        } if !is_modified_enter => Some(ComposerAction::Submit),
        KeyEvent {
            code: Key::Char('c' | 'C'),
            modifiers,
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            Some(ComposerAction::Interrupt(InterruptSource::CtrlC))
        }
        KeyEvent { code: Key::Esc, .. } => Some(ComposerAction::Interrupt(InterruptSource::Esc)),
        KeyEvent {
            code: Key::BackTab, ..
        } => Some(ComposerAction::CycleMode),
        _ => EditAction::from_key(key).map(ComposerAction::Edit),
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

pub struct Composer {
    editor: TextEditor,
    locked: bool,
    argument_hint: String,
    /// Reads the open picker's route from its owner.
    picker_route: Box<dyn Fn() -> PickerRoute>,
    /// The stores its Checklist keys act on: the Session's todos and the UI Store's requests.
    checklist: Option<(Shared<AgentStore>, Shared<UiStore>)>,
}

/// Replaces the draft, as a restored one is, which has no typed handle.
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
        Self {
            editor: TextEditor::new(theme),
            locked: false,
            argument_hint: String::new(),
            picker_route: Box::new(|| PickerRoute::Closed),
            checklist: None,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.argument_hint.clear();
        self.editor.clear();
    }

    /// Replaces the `@` token before the cursor with a reference to `path`.
    fn replace_active_file_reference_token(&mut self, path: &str) {
        let chars = self.editor.text().chars().collect::<Vec<_>>();
        let cursor = self.editor.cursor().unwrap_or(chars.len()).min(chars.len());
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
        let replacement = format!("{} ", Self::format_file_reference_token(path));
        self.editor.replace_range(token_start..cursor, &replacement);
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

    /// Reads time from `clock` instead of the wall clock.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.editor = self.editor.with_clock(clock);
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

    /// Lines in the draft, never fewer than one.
    pub(crate) fn line_count(&self) -> usize {
        self.editor.line_count()
    }

    /// The draft.
    pub(crate) fn text(&self) -> String {
        self.editor.text()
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
        self.argument_hint.clear();
        self.editor.set_text_with_cursor(text, cursor);
    }

    /// Switches to the named theme.
    pub(crate) fn set_theme_named(&mut self, name: &str) {
        self.editor.set_theme(resolve(name));
    }

    /// Replaces the `@` token at the cursor with `path`; a locked Composer ignores it.
    pub(crate) fn insert_file_reference(&mut self, path: &str) {
        if !self.locked {
            self.replace_active_file_reference_token(path);
        }
    }

    /// Shows the cursor and restarts its blink, as after a picker selection.
    pub(crate) fn reset_cursor(&mut self) {
        self.editor.reset_cursor();
    }

    fn submit(&mut self) -> Option<UiMsg> {
        let text = self.editor.text();
        if text.trim().is_empty() {
            return None;
        }
        if !input_fits(&text) {
            self.editor.set_limit_error(true);
            return None;
        }
        // Clearing is owned by the model after accepting the submit.
        Some(UiMsg::SubmitComposer(text))
    }

    fn changed_msg(result: CmdResult) -> Option<UiMsg> {
        match result {
            CmdResult::Changed(_) | CmdResult::Visual => Some(UiMsg::ComposerChanged),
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
        self.editor.blink();
        let theme = self.editor.theme().clone();

        let separator = "─".repeat(usize::from(area.width));
        frame.render_widget(
            Paragraph::new(separator.as_str()).style(theme.secondary),
            Rect::new(area.x, area.y, area.width, 1),
        );

        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(if self.editor.limit_error() {
                    INPUT_LIMIT_ERROR.to_string()
                } else if self.argument_hint.is_empty() {
                    separator
                } else {
                    format!("─ {} ", self.argument_hint)
                })
                .style(theme.secondary),
                Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
            );
        }

        let content_height = area.height.saturating_sub(2);
        if content_height == 0 {
            return;
        }

        let gutter_lines = std::iter::once(Line::styled("> ", theme.accent_bold))
            .chain(std::iter::repeat_n(
                Line::styled("  ", Style::default()),
                usize::from(content_height.saturating_sub(1)),
            ))
            .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(Text::from(gutter_lines)),
            Rect::new(area.x, area.y + 1, area.width.min(2), content_height),
        );

        self.editor.draw(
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
        self.editor.query(attr)
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Custom(COMPOSER_TEXT_ATTR) {
            if let AttrValue::String(text) = value {
                self.argument_hint.clear();
                self.editor.restore(&text);
            }
            return;
        }
        self.editor.attr(attr, value);
    }

    fn state(&self) -> State {
        self.editor.state()
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        self.editor.perform(cmd)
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
            let sanitized = self.editor.paste(text)?;
            if picker.is_file() {
                return Some(UiMsg::FilePickerPaste { text: sanitized });
            }
            return Some(UiMsg::ComposerChanged);
        }

        let key = ev.as_keyboard()?;
        if !picker.is_open()
            && let Some(intent) = self.history_intent(key)
        {
            return Some(intent);
        }
        let action = key_to_action(key);
        if let Some(ComposerAction::Edit(edit)) = &action
            && !self.editor.admits(edit)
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
                let result = self.editor.edit(&EditAction::Newline);
                return Self::changed_msg(result);
            }

            if picker.is_file() {
                match key {
                    KeyEvent {
                        code: Key::Backspace,
                        ..
                    } => {
                        let deleted_char = self.editor.char_before_cursor();
                        let _ = self.editor.edit(&EditAction::Delete);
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
                        let _ = self.editor.edit(&EditAction::Type(*ch));
                        return Some(UiMsg::FilePickerAppend { ch: *ch });
                    }
                    _ => {}
                }
            }

            return self.picker_msg(key);
        }

        if self.checklist_key(key) {
            return None;
        }

        if matches!(key.code, Key::Char('/'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && (self.editor.text().is_empty() || self.editor.is_at_start())
        {
            return Some(UiMsg::OpenPicker(PickerKind::Commands));
        }

        if matches!(key.code, Key::Char('?'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.editor.text().is_empty()
        {
            return Some(UiMsg::OpenPicker(PickerKind::Help));
        }

        if matches!(key.code, Key::Char('@'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.editor.is_at_word_start()
        {
            let _ = self.editor.edit(&EditAction::Type('@'));
            return Some(UiMsg::OpenPicker(PickerKind::Files));
        }

        match action? {
            ComposerAction::Submit => self.submit(),
            ComposerAction::Interrupt(source) => Some(UiMsg::Interrupt(source)),
            ComposerAction::CycleMode => Some(UiMsg::CycleMode),
            ComposerAction::Edit(edit) => Self::changed_msg(self.editor.edit(&edit)),
        }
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
        match EditAction::from_key(key)? {
            EditAction::Move(Direction::Up) => self
                .editor
                .is_at_vertical_edge(-1)
                .then_some(UiMsg::HistoryOlder),
            EditAction::Move(Direction::Down) => {
                self.editor
                    .is_at_vertical_edge(1)
                    .then_some(UiMsg::HistoryNewer {
                        agents_shortcut: key.code == Key::Down && key.modifiers.is_empty(),
                    })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
