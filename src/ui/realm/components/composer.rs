use crate::input_limits::{INPUT_LIMIT_ERROR, input_fits};
use crate::ui::realm::components::activity::activity_props;
use crate::ui::realm::components::prompt::Clock;
use crate::ui::realm::components::text_editor::{EditAction, TextEditor};
use crate::ui::realm::interrupt::{InterruptSource, Interrupter};
use crate::ui::realm::layout::Measure;
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::types::{SubmissionSource, UiMsg};
use crate::ui::store::agent::{agent_gone, awaiting, composer_free, mode};
use crate::ui::store::turn::{SessionTurnMemo, TurnAction, TurnInputs, TurnOverride, TurnSummary};
use crate::ui::store::ui::{
    ActiveTheme, PickerKey, PickerRequest, UiAction, modal_picker_open, picker_open, picker_opens,
};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::views::Activity;
use std::sync::Arc;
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

/// A recall of Composer History: an Up or Down that would leave the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryStep {
    Older,
    /// Only plain Down carries the Agents shortcut; Ctrl+N does not.
    Newer {
        agents_shortcut: bool,
    },
}

/// A controlled input over the Composer Store: each keystroke edits the editor and dispatches
/// `edit`; when the store's draft is not the `Arc` the editor last matched, another writer
/// changed it and the editor is reset to the store's text and cursor, before a key is handled as
/// well as when drawing, so a key never edits stale text.
pub struct Composer {
    editor: TextEditor,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    store: Shared<ComposerStore>,
    /// The draft the editor last matched.
    synced: Arc<str>,
    /// The theme the editor is styled in, by its canonical name.
    theme_name: &'static str,
    /// The turn scan a submission reads to tell whether an interruption or error is on show.
    turn: Shared<SessionTurnMemo>,
    /// Carries out an interrupt key.
    interrupter: Interrupter,
    /// How many picker requests the cursor was last restarted for.
    picker_opens_seen: u64,
    /// The modes Shift-Tab cycles through, and the mode in force until a Session says otherwise.
    modes: Vec<ModeCatalogEntry>,
    startup_mode: String,
}

/// Sends `text` to the Agent unchanged and records the submission as awaiting its answer. The
/// Agent owns what the text means and whether it is acceptable (blank, oversized, blocked
/// Skill). A submission already awaiting, or an approval or question on screen, sends nothing;
/// a new one supersedes an earlier interruption or error and the notice; with the Agent gone,
/// `/quit` is the one built-in the UI can honour. True when it was sent.
pub(crate) fn send_submission(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    turn: &Shared<SessionTurnMemo>,
    text: String,
    source: SubmissionSource,
) -> bool {
    if !composer_free(agent.borrow().state()) {
        return false;
    }
    ui.borrow_mut().dispatch(UiAction::DisarmExit);
    if matches!(
        activity_props(agent, ui, turn).activity(),
        Activity::Interrupted | Activity::Error
    ) {
        let inputs = agent.borrow().select(TurnInputs::of);
        let mut ui = ui.borrow_mut();
        ui.dispatch(UiAction::Turn(TurnAction::Hold(None)));
        ui.dispatch(UiAction::Turn(TurnAction::Override(TurnOverride {
            summary: TurnSummary::Idle,
            inputs,
        })));
    }
    let is_quit = crate::command::registry::is_quit(&text);
    let gone = agent_gone(agent.borrow().state());
    if (gone && is_quit) || agent.borrow_mut().submit(text, source).is_none() {
        if is_quit {
            ui.borrow_mut().dispatch(UiAction::Quit(true));
        }
        return false;
    }
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(None)));
    true
}

impl Composer {
    /// A Composer over the stores it selects from and dispatches to, pressing interrupt keys
    /// through `interrupter`.
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        store: Shared<ComposerStore>,
        turn: Shared<SessionTurnMemo>,
        interrupter: Interrupter,
    ) -> Self {
        let ActiveTheme { name, theme } = ui.borrow().select(|ui| ui.theme.clone());
        Self {
            editor: TextEditor::new(theme),
            agent,
            ui,
            store,
            interrupter,
            // Never the store's draft, so the first key or draw loads it.
            synced: Arc::from(""),
            theme_name: name,
            turn,
            picker_opens_seen: 0,
            modes: Vec::new(),
            startup_mode: String::new(),
        }
    }

    /// A Composer over stores with no Agent behind them, for tests.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self::over(AgentStore::detached(), ComposerStore::new(Arc::default()))
    }

    /// A Composer over `agent` and `store` with fresh UI and turn state, for tests.
    #[cfg(test)]
    pub(crate) fn over(agent: AgentStore, store: ComposerStore) -> Self {
        let (agent, ui, store) = (Shared::new(agent), Shared::default(), Shared::new(store));
        let turn = Shared::default();
        let interrupter = Interrupter::new(
            agent.clone(),
            ui.clone(),
            store.clone(),
            turn.clone(),
            crate::ui::realm::components::prompt::system_clock(),
        );
        Self::new(agent, ui, store, turn, interrupter)
    }

    /// Shift-Tab cycles through `modes`, starting from `startup_mode` until a Session carries one.
    pub(crate) fn with_modes(mut self, modes: Vec<ModeCatalogEntry>, startup_mode: String) -> Self {
        self.modes = modes;
        self.startup_mode = startup_mode;
        self
    }

    /// Reads time from `clock` instead of the wall clock.
    pub(crate) fn with_clock(mut self, clock: Clock) -> Self {
        self.editor = self.editor.with_clock(clock);
        self
    }

    /// Sends the next mode, without submitting the draft. Ignored while a Modal picker is open
    /// or no modes are known.
    fn cycle_mode(&self) {
        if self.ui.borrow().select(modal_picker_open) || self.modes.is_empty() {
            return;
        }
        let current = mode(&self.agent.borrow(), &self.startup_mode);
        let next = self
            .modes
            .iter()
            .position(|candidate| candidate.id == current)
            .map_or(0, |index| (index + 1) % self.modes.len());
        self.agent
            .borrow_mut()
            .set_mode(self.modes[next].id.clone());
    }

    /// An interrupt key. The prompt owns the keys once it is drawn, so one that reaches the
    /// Composer is never a drawn prompt's.
    fn interrupt(&self, source: InterruptSource) {
        self.interrupter.press(source, false);
    }

    /// Whether the Composer is locked: a submission awaits the Agent's answer, so it drops every
    /// key but an interrupt and refuses a File Reference.
    fn locked(&self) -> bool {
        awaiting(self.agent.borrow().state()).is_some()
    }

    /// Resets the editor to the store's text and cursor when another writer changed the draft
    /// since the editor last matched it.
    fn resync(&mut self) {
        let (draft, cursor) = {
            let store = self.store.borrow();
            (store.draft().clone(), store.cursor())
        };
        if Arc::ptr_eq(&draft, &self.synced) {
            return;
        }
        self.editor.set_text(&draft, cursor);
        self.synced = draft;
    }

    /// Tells the store the editor's text and cursor, as after a keystroke.
    fn dispatch_edit(&mut self) {
        let text = self.editor.text();
        let cursor = self.editor.cursor().unwrap_or_else(|| text.chars().count());
        let mut store = self.store.borrow_mut();
        store.edit(&text, cursor);
        self.synced = store.draft().clone();
    }

    /// Dispatches the edit a command result stands for; any other result changes nothing.
    fn edited(&mut self, result: CmdResult) {
        if matches!(result, CmdResult::Changed(_) | CmdResult::Visual) {
            self.dispatch_edit();
        }
    }

    /// Takes the editor's theme from the UI Store's active one.
    fn restyle(&mut self) {
        let active = self.ui.borrow().select(|ui| ui.theme.clone());
        if active.name != self.theme_name {
            self.theme_name = active.name;
            self.editor.set_theme(active.theme);
        }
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
        match action {
            Some(page) => self.ui.borrow_mut().dispatch(page),
            None => {
                if self
                    .agent
                    .borrow()
                    .select(|session| !session.todos().is_empty())
                    .unwrap_or(false)
                {
                    self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
                }
            }
        }
        true
    }

    /// Sends the draft to the Agent. It stays until the Agent accepts it, unless it was blank or
    /// over the input limit, which the Composer refuses itself.
    fn submit(&mut self) -> Option<UiMsg> {
        let text = self.editor.text();
        if text.trim().is_empty() {
            return None;
        }
        if !input_fits(&text) {
            self.editor.set_limit_error(true);
            return None;
        }
        let source = SubmissionSource::Composer {
            draft: text.clone(),
        };
        if send_submission(&self.agent, &self.ui, &self.turn, text, source) {
            self.editor.reset_cursor();
        }
        None
    }

    /// Recalls Composer History, but only while the Composer is free: no submission awaits, and
    /// no approval or question owns the keys. Down with nothing to recall on an empty draft asks
    /// for the Agents picker.
    fn recall(&mut self, step: HistoryStep) {
        if !composer_free(self.agent.borrow().state()) {
            return;
        }
        let opens_agents = match step {
            HistoryStep::Older => {
                self.store.borrow_mut().older();
                false
            }
            HistoryStep::Newer { agents_shortcut } => {
                let shown = self.store.borrow_mut().newer();
                !shown && agents_shortcut && self.store.borrow().draft().is_empty()
            }
        };
        self.resync();
        if opens_agents {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::OpenPicker(PickerRequest::Agents));
        }
    }

    /// The history step for an Up or Down that would leave the draft.
    fn history_step(&self, key: &KeyEvent) -> Option<HistoryStep> {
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
                .then_some(HistoryStep::Older),
            EditAction::Move(Direction::Down) => {
                self.editor
                    .is_at_vertical_edge(1)
                    .then_some(HistoryStep::Newer {
                        agents_shortcut: key.code == Key::Down && key.modifiers.is_empty(),
                    })
            }
            _ => None,
        }
    }

    /// The Composer Picker open beside the Composer, if the UI Store has one asked for.
    fn composer_picker(&self) -> Option<PickerKind> {
        self.ui
            .borrow()
            .select(picker_open)
            .filter(|kind| !kind.is_modal())
    }

    /// Forwards the keys the open Composer Picker takes to it as UI Store requests: Up, Down,
    /// Enter, Esc, Ctrl-N, Ctrl-P and Ctrl-C. Returns whether `key` was one.
    fn forward_picker_key(&mut self, key: &KeyEvent) -> bool {
        let Some(forwarded) = PickerKey::from_key(key) else {
            return false;
        };
        if matches!(forwarded, PickerKey::Select | PickerKey::Close) {
            self.editor.reset_cursor();
        }
        self.ui
            .borrow_mut()
            .dispatch(UiAction::PickerKey(forwarded));
        true
    }

    /// A key while the Command Picker is open. Typing and Backspace edit the draft, which the
    /// Picker reads its query from; the keys it takes go to it; every other key does nothing.
    fn command_picker_key(&mut self, key: &KeyEvent) {
        if self.forward_picker_key(key) {
            return;
        }
        let edit = match key.code {
            Key::Backspace => EditAction::Delete,
            Key::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                EditAction::Type(ch)
            }
            _ => return,
        };
        let result = self.editor.edit(&edit);
        self.edited(result);
    }

    /// A key while the File Reference picker is open. The query is typed in the draft, so
    /// typing, Backspace and a modified Enter (a newline) edit it; the keys the Picker takes go
    /// to it; every other key does nothing.
    fn file_picker_key(&mut self, key: &KeyEvent) {
        if let Some(ComposerAction::Edit(edit)) = key_to_action(key)
            && !self.editor.admits(&edit)
        {
            return;
        }
        let is_modified_enter = matches!(key.code, Key::Enter)
            && key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
        let edit = match key.code {
            Key::Enter if is_modified_enter => EditAction::Newline,
            Key::Backspace => EditAction::Delete,
            Key::Char(ch) if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
                EditAction::Type(ch)
            }
            _ => {
                self.forward_picker_key(key);
                return;
            }
        };
        let result = self.editor.edit(&edit);
        self.edited(result);
    }
}

impl Measure for Composer {
    /// Lines in the draft, never fewer than one; the layout adds the border.
    fn desired_height(&mut self, _width: u16, _budget: u16) -> u16 {
        u16::try_from(self.store.borrow().line_count()).unwrap_or(u16::MAX)
    }
}

impl Component for Composer {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.height == 0 || area.width == 0 {
            return;
        }
        self.resync();
        self.restyle();
        // A picker was asked for since the last draw (a Modal hid the Composer meanwhile): show
        // the cursor as the Composer comes back.
        let opens = self.ui.borrow().select(picker_opens);
        if opens != self.picker_opens_seen {
            self.picker_opens_seen = opens;
            self.editor.reset_cursor();
        }
        self.editor.blink();
        let theme = self.editor.theme().clone();
        let argument_hint = self.store.borrow().argument_hint().to_string();

        let separator = "─".repeat(usize::from(area.width));
        frame.render_widget(
            Paragraph::new(separator.as_str()).style(theme.secondary),
            Rect::new(area.x, area.y, area.width, 1),
        );

        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(if self.editor.limit_error() {
                    INPUT_LIMIT_ERROR.to_string()
                } else if argument_hint.is_empty() {
                    separator
                } else {
                    format!("─ {argument_hint} ")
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
        self.editor.attr(attr, value);
    }

    fn state(&self) -> State {
        self.editor.state()
    }

    /// All editing goes through `on`, which tells the Composer Store; a command here would edit
    /// the text behind its back.
    fn perform(&mut self, _cmd: Cmd) -> CmdResult {
        CmdResult::NoChange
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Composer {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        self.resync();
        let modal = self.ui.borrow().select(modal_picker_open);
        if self.locked() {
            return ev
                .as_keyboard()
                .and_then(key_to_action)
                .and_then(|action| match action {
                    ComposerAction::Interrupt(source) => {
                        self.interrupt(source);
                        None
                    }
                    _ => None,
                });
        }

        if let Event::Paste(text) = ev {
            // The Command Picker reads its query from one typed token and a Modal hides the
            // Composer, so a paste there would be misread or land unseen. The File Reference
            // picker reads whatever was typed after its `@`, so a paste is its query.
            if modal || self.composer_picker() == Some(PickerKind::Commands) {
                return None;
            }
            self.editor.paste(text)?;
            self.dispatch_edit();
            return None;
        }

        let key = ev.as_keyboard()?;
        // A Modal has the keys (the Screen gives them to the Picker), so one that still arrives
        // here, such as the key that asked for it, is not the Composer's.
        if modal {
            return None;
        }
        match self.composer_picker() {
            Some(PickerKind::Commands) => {
                self.command_picker_key(key);
                return None;
            }
            Some(PickerKind::Files) => {
                self.file_picker_key(key);
                return None;
            }
            _ => {}
        }
        if let Some(step) = self.history_step(key) {
            self.recall(step);
            return None;
        }
        let action = key_to_action(key);
        if let Some(ComposerAction::Edit(edit)) = &action
            && !self.editor.admits(edit)
        {
            return None;
        }
        if self.checklist_key(key) {
            return None;
        }

        if matches!(key.code, Key::Char('/'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && (self.editor.text().is_empty() || self.editor.is_at_start())
        {
            // Keys queued behind the one that showed a prompt can still arrive here; the prompt
            // owns the keys, so they open nothing.
            if composer_free(self.agent.borrow().state()) {
                let _ = self.editor.edit(&EditAction::Type('/'));
                self.dispatch_edit();
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
            }
            return None;
        }

        if matches!(key.code, Key::Char('?'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.editor.text().is_empty()
        {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::OpenPicker(PickerRequest::Help));
            return None;
        }

        if matches!(key.code, Key::Char('@'))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
            && self.editor.is_at_word_start()
        {
            let _ = self.editor.edit(&EditAction::Type('@'));
            self.dispatch_edit();
            // Keys queued behind the one that showed a prompt can still arrive here; the prompt
            // owns the keys, so the `@` is text and opens nothing.
            if composer_free(self.agent.borrow().state()) {
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::OpenPicker(PickerRequest::Files));
            }
            return None;
        }

        match action? {
            ComposerAction::Submit => self.submit(),
            ComposerAction::Interrupt(source) => {
                self.interrupt(source);
                None
            }
            ComposerAction::CycleMode => {
                self.cycle_mode();
                None
            }
            ComposerAction::Edit(edit) => {
                let result = self.editor.edit(&edit);
                self.edited(result);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
