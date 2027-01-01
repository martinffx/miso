use crate::interrupt::{InterruptSource, Interrupter};
use crate::layout::Measure;
use crate::picker::picker_key;
use crate::prompt::Clock;
use crate::slash::ModeCatalogEntry;
use crate::submit::send_submission;
use crate::text_editor::{EditAction, TextEditor};
use crate::transcript::{FindKey, SelectKey};
use crate::types::UiMsg;
use crate::viewed_agent::{ViewedAgent, agent_list_key};
use miso_core::command::registry::{SlashCommandId, commands};
use miso_core::config::ThemeName;
use miso_core::input_limits::{INPUT_LIMIT_ERROR, input_fits};
use miso_core::keymap::{
    Chord, EditCommand, KeyAction, Keymap, PickerKind as OpenerKind, Resolution,
};
use miso_core::skills::SkillCatalog;
use miso_ui_components::Memo;
use miso_ui_components::theme::colors;
use miso_ui_components::transcript::position::Position;
use miso_ui_store::agent::{SubmissionSource, awaiting, composer_free, mode};
use miso_ui_store::composer::DraftKind;
use miso_ui_store::screen::{Keys, current};
use miso_ui_store::turn::SessionTurnMemo;
use miso_ui_store::ui::{
    Pending, PickerKey, PickerKind, PickerRequest, TranscriptMode, UiAction, active_theme,
    cursor_style, keymap, modal_picker_open, pending, picker_open, picker_opens, transcript_held,
    transcript_mode, transcript_selected,
};
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};
use std::ops::Range;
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

mod highlight;

/// What the highlighted ranges are read from: the draft, whether it is a Shell Draft, and the
/// Skill Catalog.
type HighlightDeps = ((Arc<str>, bool), Arc<SkillCatalog>);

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
    theme_name: ThemeName,
    /// The turn scan a submission reads to tell whether an interruption or error is on show.
    turn: Shared<SessionTurnMemo>,
    /// Carries out an interrupt key.
    interrupter: Interrupter,
    /// How many picker requests the cursor was last restarted for.
    picker_opens_seen: u64,
    /// The modes Shift-Tab cycles through, and the mode in force until a Session says otherwise.
    modes: Vec<ModeCatalogEntry>,
    startup_mode: String,
    highlights: Memo<HighlightDeps, Vec<Range<usize>>>,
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
        let name = ui.borrow().select(active_theme);
        Self {
            editor: TextEditor::new(colors(name).clone()),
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
            highlights: Memo::new(),
        }
    }

    /// A Composer over stores with no Agent behind them, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn detached() -> Self {
        Self::over(
            miso_ui_store::test_support::detached(),
            ComposerStore::new(Arc::default()),
        )
    }

    /// A Composer over `agent` and `store` with fresh UI and turn state, for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn over(agent: AgentStore, store: ComposerStore) -> Self {
        let (agent, ui, store) = (Shared::new(agent), Shared::default(), Shared::new(store));
        let turn = Shared::default();
        let interrupter = Interrupter::new(
            agent.clone(),
            ui.clone(),
            store.clone(),
            turn.clone(),
            crate::prompt::system_clock(),
        );
        Self::new(agent, ui, store, turn, interrupter)
    }

    /// Shift-Tab cycles through `modes`, starting from `startup_mode` until a Session carries one.
    pub fn with_modes(mut self, modes: Vec<ModeCatalogEntry>, startup_mode: String) -> Self {
        self.modes = modes;
        self.startup_mode = startup_mode;
        self
    }

    /// Applies reloaded Modes to Shift-Tab cycling.
    pub fn reload_modes(&mut self, modes: Vec<ModeCatalogEntry>, mode: String) {
        self.modes = modes;
        self.startup_mode = mode;
    }

    /// Reads time from `clock` instead of the wall clock.
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.interrupter = self.interrupter.with_clock(clock.clone());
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

    /// The Keymap the UI Store holds, selected where a key is handled.
    fn keymap(&self) -> Arc<Keymap> {
        self.ui.borrow().select(keymap)
    }

    /// What `key` does after the `pending` chords.
    fn resolve(&self, pending: &[Chord], key: &KeyEvent) -> Resolution {
        self.keymap().resolve(pending, Chord::from(key))
    }

    /// Stops waiting for the rest of a Key Sequence, if it was.
    fn clear_pending(&self) {
        if self.ui.borrow().select(pending).is_some() {
            self.ui.borrow_mut().dispatch(UiAction::ClearPending);
        }
    }

    /// Runs the built-in command `id` as the Command Picker would: its pure-UI built-ins open
    /// at once and the rest are sent, and the draft is left alone.
    fn run_command(&self, id: SlashCommandId) {
        let Some(command) = commands().iter().find(|command| command.id == id) else {
            return;
        };
        send_submission(
            &self.agent,
            &self.ui,
            &self.turn,
            &self.store,
            format!("/{}", command.name),
            SubmissionSource::Picker,
        );
    }

    /// An interrupt key. The prompt owns the keys once it is drawn, so one that reaches the
    /// Composer is never a drawn prompt's.
    fn interrupt(&self, source: InterruptSource) {
        self.interrupter.press(source, false);
    }

    /// Sends the queued messages now, in main only: stopping a Subagent ends its Assignment. The
    /// draft stays.
    fn send_queued(&self) {
        if self.store.borrow().viewed().is_none() {
            self.agent.borrow_mut().send_queued();
        }
    }

    /// Whether the Composer is locked: a submission awaits the Agent's answer, so it drops every
    /// key but an interrupt, a transcript mode and sending the queued messages, and refuses a File
    /// Reference.
    fn locked(&self) -> bool {
        awaiting(self.agent.borrow().state()).is_some()
    }

    /// Whether a Shell Draft is open: its text is literal, so no picker opens in it.
    fn in_shell_draft(&self) -> bool {
        self.store.borrow().draft_kind() == DraftKind::Shell
    }

    /// Backspace on an empty Shell Draft closes it instead of deleting. Returns whether it did.
    fn close_empty_shell_draft(&self, key: &KeyEvent) -> bool {
        let closes = key.code == Key::Backspace
            && key.modifiers.is_empty()
            && self.in_shell_draft()
            && self.store.borrow().draft().is_empty();
        if closes {
            self.store.borrow_mut().close_shell();
        }
        closes
    }

    /// In select mode and find the keys are the Transcript's: a paste and every key are dropped
    /// here, but for a cancel key that is not one of theirs, which means what it always does, and
    /// in find the key that toggles Verbosity, which changes what is searched. Returns whether it
    /// was a key or a paste of theirs.
    fn in_transcript_mode(&self, ev: &Event<NoUserEvent>) -> bool {
        if !matches!(ev, Event::Keyboard(_) | Event::Paste(_))
            || self
                .ui
                .borrow()
                .select(|ui| current(&self.agent.borrow(), ui).keys)
                != Keys::Transcript
        {
            return false;
        }
        let Some(key) = ev.as_keyboard() else {
            return true;
        };
        let find = self.ui.borrow().select(transcript_mode) == Some(TranscriptMode::Find);
        let theirs = if find {
            FindKey::parse(&self.keymap(), key).is_some()
        } else {
            SelectKey::parse(key).is_some()
        };
        if !theirs {
            match self.resolve(&[], key) {
                Resolution::Bound(KeyAction::Cancel) => self.interrupt(InterruptSource::CtrlC),
                Resolution::Bound(KeyAction::VerboseToggle) if find => self.toggle_verbosity(),
                _ => {}
            }
        }
        true
    }

    fn toggle_verbosity(&self) {
        self.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
    }

    fn start_transcript_mode(&self, mode: TranscriptMode) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::TranscriptMode(Some(mode)));
    }

    /// A key or a paste ends a Mouse Selection, and is then handled as usual; Esc alone does
    /// nothing more. Returns whether it was that Esc.
    fn end_selection(&self, ev: &Event<NoUserEvent>) -> bool {
        if !matches!(ev, Event::Keyboard(_) | Event::Paste(_))
            || !self.ui.borrow().select(transcript_selected)
        {
            return false;
        }
        self.ui
            .borrow_mut()
            .dispatch(UiAction::TranscriptMode(None));
        matches!(
            ev,
            Event::Keyboard(key) if key.code == Key::Esc && key.modifiers.is_empty()
        )
    }

    /// Esc on a held view follows the output again and does nothing else, unless a picker or a
    /// pending Key Sequence is open: those have their own Esc. Returns whether it did.
    fn follow_held_view(&self, ev: &Event<NoUserEvent>) -> bool {
        let esc = matches!(
            ev,
            Event::Keyboard(key) if key.code == Key::Esc && key.modifiers.is_empty()
        );
        let follows = esc
            && self.ui.borrow().select(|ui| {
                transcript_held(ui) && picker_open(ui).is_none() && pending(ui).is_none()
            });
        if follows {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::ReadFrom(Position::Latest));
        }
        follows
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
        let cursor = self.editor.cursor();
        let mut store = self.store.borrow_mut();
        store.edit(&text, cursor);
        // The store may hold other text than was typed: a `!` that opened a Shell Draft is not
        // part of it, so the editor drops it too.
        if **store.draft() != *text {
            self.editor.set_text(store.draft(), store.cursor());
        }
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
        let active = self.ui.borrow().select(active_theme);
        if active != self.theme_name {
            self.theme_name = active;
            self.editor.set_theme(colors(active).clone());
        }
    }

    /// Marks the draft's recognised tokens in the editor, rescanning only when the draft or the
    /// Skill Catalog changed.
    fn highlight(&mut self) {
        let deps = {
            let store = self.store.borrow();
            (
                (self.synced.clone(), store.draft_kind() == DraftKind::Shell),
                store.skills().clone(),
            )
        };
        let editor = &self.editor;
        let ranges = self.highlights.get(deps, |((_, shell), skills)| {
            if *shell {
                Vec::new()
            } else {
                // The editor's text, which the ranges index into, not the store's: they
                // differ by any `\r`.
                highlight::ranges(&editor.text(), skills)
            }
        });
        self.editor.set_highlights(ranges);
    }

    /// Draws the hint for a Skill's arguments one cell after the end of the text in `area`, cut
    /// to that row. Nothing when there is no room or the end of the text is out of view.
    fn draw_argument_hint(&self, frame: &mut Frame, area: Rect, style: Style) {
        let store = self.store.borrow();
        let hint = store.argument_hint();
        if hint.is_empty() || self.editor.limit_error() {
            return;
        }
        let Some((column, row)) = self.editor.end_of_text(area) else {
            return;
        };
        let column = column.saturating_add(1);
        if column < area.right() {
            frame.render_widget(
                Paragraph::new(hint).style(style),
                Rect::new(column, row, area.right() - column, 1),
            );
        }
    }

    /// Expands or collapses the Checklist, but only when there are todos.
    fn toggle_checklist(&self) {
        if self
            .agent
            .borrow()
            .select(|session| !session.todos().is_empty())
            .unwrap_or(false)
        {
            self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
        }
    }

    /// Opens the Command Picker after typing its `/`, when the draft is empty or the cursor is
    /// at its start. Returns whether it did; otherwise the key is typed.
    fn open_commands(&mut self) -> bool {
        if self.in_shell_draft() {
            return false;
        }
        if !(self.editor.text().is_empty() || self.editor.is_at_start()) {
            return false;
        }
        if !self.editor.admits(&EditAction::Type('/')) {
            return true;
        }
        // Keys queued behind the one that showed a prompt can still arrive here; the prompt
        // owns the keys, so they open nothing.
        if composer_free(self.agent.borrow().state()) {
            let _ = self.editor.edit(&EditAction::Type('/'));
            self.dispatch_edit();
            self.ui
                .borrow_mut()
                .dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        }
        true
    }

    /// Opens the Help Menu on an empty draft. Returns whether it did; otherwise the key is typed.
    fn open_help(&self) -> bool {
        if self.in_shell_draft() || !self.editor.text().is_empty() {
            return false;
        }
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Help));
        true
    }

    /// Opens the File Reference picker after typing its `@`, at a word start. Returns whether it
    /// did; otherwise the key is typed.
    fn open_files(&mut self) -> bool {
        if self.in_shell_draft() || !self.editor.is_at_word_start() {
            return false;
        }
        if !self.editor.admits(&EditAction::Type('@')) {
            return true;
        }
        let _ = self.editor.edit(&EditAction::Type('@'));
        self.dispatch_edit();
        // Keys queued behind the one that showed a prompt can still arrive here; the prompt
        // owns the keys, so the `@` is text and opens nothing.
        if composer_free(self.agent.borrow().state()) {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::OpenPicker(PickerRequest::Files));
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
            kind: self.store.borrow().draft_kind(),
            agent: self.store.borrow().viewed(),
        };
        if send_submission(&self.agent, &self.ui, &self.turn, &self.store, text, source) {
            self.editor.reset_cursor();
        }
        None
    }

    /// Recalls Composer History, which only main has, but only while the Composer is free: no
    /// submission awaits, and no approval or question owns the keys. Down with nothing newer to
    /// recall on an empty draft gives the keys to the Agent List, when `enters_list`.
    fn recall(&mut self, direction: Direction, enters_list: bool) {
        if !composer_free(self.agent.borrow().state()) {
            return;
        }
        let down = direction == Direction::Down;
        let mut history = self.store.borrow_mut();
        let recalled = if down {
            history.newer()
        } else {
            history.older()
        };
        drop(history);
        self.resync();
        let blank_prompt = !self.in_shell_draft() && self.store.borrow().draft().is_empty();
        if !recalled && enters_list && down && blank_prompt {
            self.ui.borrow_mut().dispatch(UiAction::FocusList);
        }
    }

    /// The cursor move for a key that moves the cursor up or down, and whether it may enter the
    /// Agent List: only plain Up and Down may, not Ctrl+P and Ctrl+N. The history step, or the
    /// list, is taken when the move leaves the cursor where it was.
    fn history_step(&self, key: &KeyEvent) -> Option<(Direction, bool)> {
        // Only a chord bound directly recalls history; a modified arrow that falls back moves
        // the cursor but does not.
        let direction = match self.keymap().resolve_exact(&[], Chord::from(key)) {
            Resolution::Bound(KeyAction::Edit(EditCommand::CursorUp)) => Direction::Up,
            Resolution::Bound(KeyAction::Edit(EditCommand::CursorDown)) => Direction::Down,
            _ => return None,
        };
        let plain = key.modifiers.is_empty() && matches!(key.code, Key::Up | Key::Down);
        Some((direction, plain))
    }

    /// The Composer Picker open beside the Composer, if the UI Store has one asked for.
    fn composer_picker(&self) -> Option<PickerKind> {
        self.ui
            .borrow()
            .select(picker_open)
            .filter(|kind| !kind.is_modal())
    }

    /// Forwards the keys the open Composer Picker takes to it as UI Store requests: Up, Down,
    /// Enter, Esc, Ctrl-N, Ctrl-P, Ctrl-C, Tab and Shift+Tab. Returns whether `key` was one.
    fn forward_picker_key(&mut self, key: &KeyEvent) -> bool {
        let Some(forwarded) = picker_key(key).or_else(|| tab_key(key)) else {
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
        let Some(edit) = EditAction::typed(key) else {
            return;
        };
        let result = self.editor.edit(&edit);
        self.edited(result);
    }

    /// A key while the File Reference picker is open. The query is typed in the draft, so
    /// typing, Backspace and a modified Enter (a newline) edit it; the keys the Picker takes go
    /// to it; every other key does nothing.
    fn file_picker_key(&mut self, key: &KeyEvent) {
        // Hard-coded so a rebound newline cannot take the key the Picker selects with.
        let is_modified_enter = matches!(key.code, Key::Enter)
            && key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
        let edit = if is_modified_enter {
            EditAction::Newline
        } else {
            match EditAction::typed(key) {
                Some(edit) => edit,
                None => {
                    self.forward_picker_key(key);
                    return;
                }
            }
        };
        let result = self.editor.edit(&edit);
        self.edited(result);
    }
}

/// The keys only a Composer Picker takes, so not among those `picker_key` shares with Modals:
/// Tab completes and Shift+Tab, however the terminal reports it, goes back.
fn tab_key(key: &KeyEvent) -> Option<PickerKey> {
    match (key.code, key.modifiers) {
        (Key::Tab, KeyModifiers::NONE) => Some(PickerKey::Complete),
        (Key::Tab, KeyModifiers::SHIFT)
        | (Key::BackTab, KeyModifiers::NONE | KeyModifiers::SHIFT) => Some(PickerKey::Previous),
        _ => None,
    }
}

impl Measure for Composer {
    /// Rows the draft takes wrapped at `width` less the `> ` gutter, never fewer than one; the
    /// layout adds the border.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.resync();
        self.editor.rows(width.saturating_sub(2))
    }
}

impl Component for Composer {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.height == 0 || area.width == 0 {
            return;
        }
        self.resync();
        self.restyle();
        self.editor
            .set_cursor(self.ui.borrow().select(cursor_style));
        // A picker was asked for since the last draw (a Modal hid the Composer meanwhile): show
        // the cursor as the Composer comes back.
        let opens = self.ui.borrow().select(picker_opens);
        if opens != self.picker_opens_seen {
            self.picker_opens_seen = opens;
            self.editor.reset_cursor();
        }
        self.editor.blink();
        let theme = self.editor.theme().clone();
        let viewed = ViewedAgent::of(
            self.agent.borrow().state(),
            self.store.borrow().viewed(),
            &theme,
        );

        // A Shell Draft draws its border and prompt glyph in the accent colour.
        let shell = self.in_shell_draft();
        let border = if shell {
            Style::default().fg(theme.accent)
        } else {
            theme.secondary
        };
        let separator = "─".repeat(usize::from(area.width));
        let top = viewed.as_ref().map_or_else(
            || Line::styled(separator.as_str(), border),
            |viewed| viewed.border(area.width, border),
        );
        frame.render_widget(
            Paragraph::new(top),
            Rect::new(area.x, area.y, area.width, 1),
        );

        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(if self.editor.limit_error() {
                    INPUT_LIMIT_ERROR.to_string()
                } else {
                    separator
                })
                .style(border),
                Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
            );
        }

        let content_height = area.height.saturating_sub(2);
        if content_height == 0 {
            return;
        }

        let gutter_lines = std::iter::once(Line::styled(
            if shell { "! " } else { "> " },
            theme.accent_bold,
        ))
        .chain(std::iter::repeat_n(
            Line::styled("  ", Style::default()),
            usize::from(content_height.saturating_sub(1)),
        ))
        .collect::<Vec<_>>();
        frame.render_widget(
            Paragraph::new(Text::from(gutter_lines)),
            Rect::new(area.x, area.y + 1, area.width.min(2), content_height),
        );

        let text = Rect::new(
            area.x.saturating_add(2),
            area.y + 1,
            area.width.saturating_sub(2),
            content_height,
        );
        // Find's query has the only cursor.
        let finding = self.ui.borrow().select(transcript_mode) == Some(TranscriptMode::Find);
        let focused = matches!(
            self.editor.query(Attribute::Focus),
            Some(QueryResult::Owned(AttrValue::Flag(true)))
        );
        self.editor.set_focused(focused && !finding);
        self.highlight();
        self.editor.draw(frame, text);
        self.editor.set_focused(focused);
        self.draw_argument_hint(frame, text, theme.muted);
        if let Some(viewed) = viewed.filter(|_| !shell && self.editor.text().is_empty()) {
            viewed.draw_placeholder(frame, text, theme.muted);
        }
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
        // In this order: Esc takes one of them at a time.
        if self.in_transcript_mode(ev)
            || crate::footer_selection::dismiss(&self.ui, ev)
            || self.end_selection(ev)
            || self.follow_held_view(ev)
            || agent_list_key(&self.agent, &self.ui, ev)
        {
            return None;
        }
        let modal = self.ui.borrow().select(modal_picker_open);
        if self.locked() {
            if let Some(key) = ev.as_keyboard() {
                match self.resolve(&[], key) {
                    Resolution::Bound(KeyAction::Interrupt) => self.interrupt(InterruptSource::Esc),
                    Resolution::Bound(KeyAction::Cancel) => self.interrupt(InterruptSource::CtrlC),
                    Resolution::Bound(KeyAction::TranscriptSelect) => {
                        self.start_transcript_mode(TranscriptMode::Select);
                    }
                    Resolution::Bound(KeyAction::TranscriptFind) => {
                        self.start_transcript_mode(TranscriptMode::Find);
                    }
                    // The message just submitted may be the one to send.
                    Resolution::Bound(KeyAction::SendQueued) if !modal => self.send_queued(),
                    _ => {}
                }
            }
            return None;
        }

        if let Event::Paste(text) = ev {
            self.clear_pending();
            // The Command Picker reads its query from one typed token and a Modal hides the
            // Composer, so a paste there would be misread or land unseen. The File Reference
            // picker reads whatever was typed after its `@`, so a paste is its query, or closes it
            // over a previewed row.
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
        let waiting = self.ui.borrow().select(pending);
        // A key that continues a Key Sequence is neither history nor typing.
        let continuing = waiting.is_some();
        let chords = waiting.as_ref().map_or(&[][..], Pending::chords);
        if continuing && key.code == Key::Esc {
            self.clear_pending();
            return None;
        }
        if !continuing && let Some((direction, enters_list)) = self.history_step(key) {
            // The cursor steps through the draft's rows first; at an edge it stays and history
            // is recalled.
            match self.editor.edit(&EditAction::Move(direction)) {
                CmdResult::NoChange => self.recall(direction, enters_list),
                moved => self.edited(moved),
            }
            return None;
        }
        let resolution = self.resolve(chords, key);
        if resolution == Resolution::Prefix {
            // Keys queued behind the one that showed a prompt are the prompt's, not a sequence's.
            if composer_free(self.agent.borrow().state()) {
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::KeyPending(Chord::from(key)));
            }
            return None;
        }
        self.clear_pending();
        if continuing && resolution == Resolution::Unbound {
            return None;
        }
        if resolution == Resolution::Unbound && self.close_empty_shell_draft(key) {
            return None;
        }
        // What the key edits: a bound edit or newline, or typing. An opener key not taken below
        // is typed too, unless it ended a sequence: there its last key is not text.
        let edit = match resolution {
            Resolution::Bound(KeyAction::Edit(command)) => Some(EditAction::from(command)),
            Resolution::Bound(KeyAction::Newline) => Some(EditAction::Newline),
            Resolution::Bound(KeyAction::OpenPicker(_)) if continuing => None,
            Resolution::Unbound | Resolution::Bound(KeyAction::OpenPicker(_)) => {
                EditAction::typed(key)
            }
            _ => None,
        };
        if let Some(edit) = &edit
            && !self.editor.admits(edit)
        {
            return None;
        }
        // The guards keep a typed `/`, `?` or `@` text. An opener whose guard fails leaves a
        // single key to be typed, below; a sequence's last key is never typed.
        match resolution {
            Resolution::Bound(KeyAction::OpenPicker(OpenerKind::Commands))
                if self.open_commands() =>
            {
                return None;
            }
            Resolution::Bound(KeyAction::OpenPicker(OpenerKind::Help)) if self.open_help() => {
                return None;
            }
            Resolution::Bound(KeyAction::OpenPicker(OpenerKind::Files)) if self.open_files() => {
                return None;
            }
            _ => {}
        }

        if let Some(edit) = edit {
            let result = self.editor.edit(&edit);
            self.edited(result);
            return None;
        }
        match resolution {
            Resolution::Bound(KeyAction::Submit) => return self.submit(),
            Resolution::Bound(KeyAction::Interrupt) => self.interrupt(InterruptSource::Esc),
            Resolution::Bound(KeyAction::Cancel) => self.interrupt(InterruptSource::CtrlC),
            Resolution::Bound(KeyAction::CycleMode) => self.cycle_mode(),
            Resolution::Bound(KeyAction::SendQueued) => self.send_queued(),
            Resolution::Bound(KeyAction::Command(id)) => self.run_command(id),
            Resolution::Bound(KeyAction::TranscriptSelect) => {
                self.start_transcript_mode(TranscriptMode::Select);
            }
            Resolution::Bound(KeyAction::TranscriptFind) => {
                self.start_transcript_mode(TranscriptMode::Find);
            }
            Resolution::Bound(KeyAction::ChecklistToggle) => self.toggle_checklist(),
            Resolution::Bound(KeyAction::VerboseToggle) => self.toggle_verbosity(),
            // A key that was not an edit (see above), an opener that typed instead, or a
            // Prefix, which returned above.
            Resolution::Bound(_) | Resolution::Prefix | Resolution::Unbound => {}
        }
        None
    }
}

#[cfg(test)]
mod tests;
