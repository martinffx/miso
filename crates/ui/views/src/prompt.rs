//! The shared tabbed prompt panel: tabs, per-tab drafts, arming and key handling.
//!
//! [`PromptPanel`] is presentation state only. It knows no domain types: adapters give it tabs
//! keyed by `K` and map the [`PanelOutcome`] it returns back to commands. It never marks a tab
//! sent; the adapters set [`TabState`] from the prompt queue.

use miso_ui_components::ScrollList;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::text_editor::TextEditor;
use miso_core::config::ThemeName;
use miso_core::keymap::Keymap;
use miso_ui_components::theme::colors;
use miso_ui_store::ui::{active_theme, cursor_style};
use miso_ui_store::{Shared, UiStore};
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute};

mod render;
pub(super) use render::body_text_width;
mod wrap;
pub(super) use wrap::{wrap_to_width, wrapped_lines};

/// Source of the current time. `Model` hands its own to the panels, so tests move time for all of them at once.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The wall clock, for everything that is not a test.
pub fn system_clock() -> Clock {
    Arc::new(Instant::now)
}

/// Source of the wall-clock time, which turn start times are measured on. Separate from
/// [`Clock`], which is monotonic and only orders frames.
pub type WallClock = Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>;

/// The system's wall clock, for everything that is not a test.
pub fn system_wall_clock() -> WallClock {
    Arc::new(chrono::Utc::now)
}

/// How long Enter stays off after a tab is shown or a key moved the choice, so a keystroke already
/// on its way when the selection moved cannot land on a call nobody has had time to read.
pub(super) const DWELL: Duration = Duration::from_millis(300);

/// The dwell where Enter could start a repo's servers or trust a folder. A held key first repeats
/// after about 500 ms and the repeat looks like a new press, so `DWELL` would let it through.
pub const HELD_KEY_DWELL: Duration = Duration::from_secs(1);

/// Indents an option's description and note under its label.
const DETAIL_INDENT: &str = "     ";

/// One numbered choice on a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptOption {
    pub label: String,
    pub description: Option<String>,
}

/// Where a tab stands, as set by the adapter from the prompt queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TabState {
    Open,
    Sent,
    Answered,
    /// The agent refused the last answer; the tab can be answered again.
    Rejected(String),
}

impl TabState {
    fn accepts_commit(&self) -> bool {
        !matches!(self, Self::Sent)
    }
}

/// One tab. The panel sanitizes everything it draws (label, banner, body, options, chip). An
/// adapter may sanitize earlier, and must where it counts or clips lines; sanitizing twice is
/// harmless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptTab<K> {
    pub key: K,
    pub label: String,
    /// One line pinned under the tab strip that scrolling cannot hide, such as a warning.
    pub banner: Option<String>,
    pub body: Vec<BodyLine>,
    /// How many leading logical lines of `body` (after splitting each on `\n`) identify the call. The tab does not accept Enter
    /// until the user has had them on screen, scrolling to them if need be.
    pub required_lines: usize,
    pub options: Vec<PromptOption>,
    pub state: TabState,
}

/// How loud a body line is: Strong identifies the call, Muted explains it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Strong,
    Muted,
}

/// One line of a tab's body and how loud it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BodyLine {
    pub tone: Tone,
    pub text: String,
    /// Every row after the first is indented, so that none can be read as a line of its own.
    pub hanging: bool,
}

impl BodyLine {
    pub(crate) fn strong(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Strong,
            text: text.into(),
            hanging: false,
        }
    }

    pub(crate) fn muted(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Muted,
            text: text.into(),
            hanging: false,
        }
    }

    /// This line, with its rows after the first indented.
    pub(crate) fn hanging(self) -> Self {
        Self {
            hanging: true,
            ..self
        }
    }
}

/// What a key press asks of the adapter. Nothing else leaves the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PanelOutcome<K> {
    /// The user chose option `option` on tab `key`, with the note written on that option.
    Commit {
        key: K,
        option: usize,
        note: String,
    },
    Interrupt,
}

/// What the user has entered on one tab.
#[derive(Debug, Default, Clone)]
struct Draft {
    highlight: usize,
    /// Notes by option index: a note stays on the option it was written on.
    notes: HashMap<usize, String>,
}

impl Draft {
    /// The note on the highlighted option, empty if it has none.
    fn note(&self) -> &str {
        self.notes.get(&self.highlight).map_or("", String::as_str)
    }
}

/// Whether Enter acts. The panel is disarmed whenever the selected tab changes. It is shown once a draw has had the tab's required rows on screen,
/// and acts only after the dwell, so a key meant for the previous tab cannot land on one the
/// user has not had time to read.
#[derive(Debug, Clone, Copy)]
enum Arming {
    Disarmed,
    ShownAt(Instant),
}

pub(crate) struct PromptPanel<K> {
    clock: Clock,
    dwell: Duration,
    /// The theme the panel is styled to; a follow compares names, not themes.
    theme: ThemeName,
    body_list: ScrollList,
    option_list: ScrollList,
    chip: String,
    tabs: Vec<PromptTab<K>>,
    selected: Option<K>,
    drafts: HashMap<K, Draft>,
    editor: TextEditor,
    /// The keys the note editor resolves through.
    keymap: Arc<Keymap>,
    editing: bool,
    arming: Arming,
    /// The tab the last frame drew, so keys that arrive before a tab was ever drawn can be told
    /// from keys meant for it.
    drawn: Option<K>,
    /// The open editor's label; `None` reads `note`.
    editor_label: Option<String>,
    /// A message hanging under the open editor.
    editor_error: Option<String>,
    /// Replaces the footer keys; a panel with one has no notes, so Tab does not open the editor.
    footer_text: Option<String>,
    /// Replaces `footer_text` while the body does not fit, to name the keys that scroll it.
    scroll_footer: Option<String>,
    /// A commit keeps the selected tab instead of moving to the next open one.
    stay_on_commit: bool,
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    pub(crate) fn new(theme: ThemeName, clock: Clock) -> Self {
        Self {
            clock,
            dwell: DWELL,
            body_list: ScrollList::default(),
            option_list: ScrollList::default(),
            editor: TextEditor::new(colors(theme).clone()),
            keymap: Arc::default(),
            theme,
            chip: String::new(),
            tabs: Vec::new(),
            selected: None,
            drafts: HashMap::new(),
            editing: false,
            arming: Arming::Disarmed,
            drawn: None,
            editor_label: None,
            editor_error: None,
            footer_text: None,
            scroll_footer: None,
            stay_on_commit: false,
        }
    }

    /// A commit keeps the selected tab instead of moving to the next open one.
    pub(crate) fn staying_on_commit(mut self) -> Self {
        self.stay_on_commit = true;
        self
    }

    /// The note editor resolves its keys through `keymap`.
    pub(crate) fn with_keymap(mut self, keymap: Arc<Keymap>) -> Self {
        self.editor = self.editor.with_keymap(keymap.clone());
        self.keymap = keymap;
        self
    }

    /// Labels the open editor (`{label}: `, `note` by default) and hangs `error` under it.
    pub(crate) fn set_editor(&mut self, label: Option<String>, error: Option<String>) {
        self.editor_label = label;
        self.editor_error = error;
        self.option_list.invalidate();
    }

    /// Return to the ordinary prompt keys when a CLI request leaves the screen.
    pub(crate) fn reset_footer(&mut self) {
        self.footer_text = None;
        self.scroll_footer = None;
    }

    /// Replaces the footer text. With a footer set, Tab no longer opens the note editor.
    pub(crate) fn set_footer(&mut self, text: impl Into<String>) {
        self.footer_text = Some(text.into());
        self.scroll_footer = None;
    }

    /// As `set_footer`, with `scrolling` in place of `text` while the body does not fit.
    pub(crate) fn set_footers(&mut self, text: impl Into<String>, scrolling: impl Into<String>) {
        self.set_footer(text);
        self.scroll_footer = Some(scrolling.into());
    }

    /// Sets the draft of tab `key` and opens the editor on that option, as Tab would.
    ///
    /// The editor takes typing at once, but a commit disarms the panel and Enter commits only
    /// once a draw has re-armed it and the dwell has passed (`without_dwell` in tests makes the
    /// draw alone enough). Until then Enter on the editor is inert.
    pub(crate) fn open_editor(&mut self, key: K, highlight: usize, text: String) {
        self.set_draft(key, highlight, text);
        if self.selected == Some(key) {
            self.set_editing(true);
        }
    }

    /// Closes the editor without a commit and forgets its label and error.
    pub(crate) fn close_editor(&mut self) {
        self.editor_label = None;
        self.editor_error = None;
        self.set_editing(false);
    }

    /// How long a tab must have been shown before Enter acts on it.
    pub(crate) fn set_dwell(&mut self, dwell: Duration) {
        self.dwell = dwell;
    }

    /// Enter acts as soon as a draw has shown the tab.
    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.dwell = Duration::ZERO;
        self
    }

    fn is_armed(&self) -> bool {
        match self.arming {
            Arming::Disarmed => false,
            Arming::ShownAt(at) => (self.clock)() >= at + self.dwell,
        }
    }

    /// Follows the UI Store's theme and text cursor. The panel is restyled only when the theme's
    /// name is not the one it has.
    pub(crate) fn follow_style(&mut self, ui: &Shared<UiStore>) {
        let (active, cursor) = ui
            .borrow()
            .select(|ui| (active_theme(ui), cursor_style(ui)));
        if self.theme != active {
            self.set_theme(active);
        }
        self.editor.set_cursor(cursor);
    }

    /// Restyles the panel and its note editor. Drafts are kept.
    fn set_theme(&mut self, theme: ThemeName) {
        self.editor = TextEditor::new(colors(theme).clone()).with_keymap(self.keymap.clone());
        self.theme = theme;
        self.load_note();
        self.body_list.invalidate();
        self.option_list.invalidate();
    }

    /// Whether the note editor has the keyboard, so adapters leave letter keys to it.
    pub(crate) fn is_editing(&self) -> bool {
        self.editing
    }

    pub(crate) fn selected(&self) -> Option<K> {
        self.selected
    }

    /// Forgets every tab and draft but keeps the theme and clock.
    pub(crate) fn clear(&mut self) {
        self.tabs.clear();
        self.selected = None;
        self.drafts.clear();
        self.editing = false;
        self.editor_label = None;
        self.editor_error = None;
        self.arming = Arming::Disarmed;
        self.drawn = None;
        self.load_note();
        self.body_list.reset();
        self.option_list.reset();
    }

    /// Shows tab `key`, if the panel has it.
    pub(crate) fn select(&mut self, key: K) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.key == key) {
            self.select_tab(index);
        }
    }

    /// Whether a frame has drawn the selected tab since it took the keyboard.
    pub(crate) fn is_drawn(&self) -> bool {
        self.selected.is_some() && self.drawn == self.selected
    }

    /// Sets the highlight and note of tab `key`, as if the user had entered them.
    pub(crate) fn set_draft(&mut self, key: K, highlight: usize, note: String) {
        let last = self
            .tabs
            .iter()
            .find(|tab| tab.key == key)
            .map(|tab| tab.options.len().saturating_sub(1));
        let highlight = last.map_or(highlight, |last| highlight.min(last));
        let notes = if note.is_empty() {
            HashMap::new()
        } else {
            HashMap::from([(highlight, note)])
        };
        self.drafts.insert(key, Draft { highlight, notes });
        self.load_note();
        self.option_list.invalidate();
    }

    /// Shows tab `key`, if it is selected, as if it had just been opened: from the top, with nothing
    /// read, and with the choice off until a draw has shown it and the dwell has passed. For a tab
    /// whose options now stand for something else.
    pub(crate) fn restart(&mut self, key: K) {
        if self.selected == Some(key) {
            self.arming = Arming::Disarmed;
            self.body_list.reset();
            self.option_list.reset();
        }
    }

    /// Passes on what the application says about the keys. When another prompt takes them, tab `key`
    /// has to be shown again: a key meant for that prompt must not choose here once it goes.
    pub(crate) fn follow_focus(&mut self, key: K, attr: Attribute, value: &AttrValue) {
        if attr == Attribute::Focus && *value == AttrValue::Flag(false) {
            self.restart(key);
        }
    }

    /// Marks the selected tab as shown long enough, so Enter acts on it.
    #[cfg(test)]
    pub(crate) fn arm(&mut self) {
        self.arming = Arming::ShownAt((self.clock)());
    }

    /// Replaces the tabs. Drafts of keys that remain are kept. If the selected key is gone, the
    /// selection moves to the next surviving tab in the old order, else the nearest earlier one.
    pub(crate) fn set_tabs(&mut self, chip: impl Into<String>, tabs: Vec<PromptTab<K>>) {
        self.chip = chip.into();
        self.drafts
            .retain(|key, _| tabs.iter().any(|tab| tab.key == *key));
        for tab in &tabs {
            if let Some(draft) = self.drafts.get_mut(&tab.key) {
                draft.highlight = draft.highlight.min(tab.options.len().saturating_sub(1));
            }
        }
        let selected = self.reconciled_selection(&tabs);
        let moved = selected != self.selected;
        self.tabs = tabs;
        self.selected = selected;
        if moved {
            self.arming = Arming::Disarmed;
            self.editing = false;
            self.load_note();
            self.body_list.reset();
            self.option_list.reset();
        } else {
            self.body_list.invalidate();
            self.option_list.invalidate();
        }
    }

    fn reconciled_selection(&self, tabs: &[PromptTab<K>]) -> Option<K> {
        let survives = |key: &K| tabs.iter().any(|tab| tab.key == *key);
        let Some(current) = self.selected else {
            return tabs.first().map(|tab| tab.key);
        };
        if survives(&current) {
            return Some(current);
        }
        let old: Vec<K> = self.tabs.iter().map(|tab| tab.key).collect();
        let at = old.iter().position(|key| *key == current).unwrap_or(0);
        old[(at + 1).min(old.len())..]
            .iter()
            .find(|key| survives(key))
            .or_else(|| {
                old[..at.min(old.len())]
                    .iter()
                    .rev()
                    .find(|key| survives(key))
            })
            .copied()
            .or_else(|| tabs.first().map(|tab| tab.key))
    }

    fn selected_index(&self) -> Option<usize> {
        let key = self.selected?;
        self.tabs.iter().position(|tab| tab.key == key)
    }

    fn selected_tab(&self) -> Option<&PromptTab<K>> {
        self.tabs.get(self.selected_index()?)
    }

    fn draft_mut(&mut self) -> Option<&mut Draft> {
        let key = self.selected?;
        Some(self.drafts.entry(key).or_default())
    }

    fn load_note(&mut self) {
        let note = self
            .selected
            .and_then(|key| self.drafts.get(&key))
            .map(|draft| draft.note().to_owned())
            .unwrap_or_default();
        self.editor.set_text(&note, note.chars().count());
    }

    fn set_editing(&mut self, editing: bool) {
        self.editing = editing;
        if editing {
            // The editor opens on the highlighted option's own note.
            self.load_note();
        }
        self.option_list.invalidate();
        self.editor.set_focused(editing);
    }

    fn select_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if self.selected == Some(tab.key) {
            return;
        }
        self.selected = Some(tab.key);
        self.arming = Arming::Disarmed;
        self.editing = false;
        self.load_note();
        self.body_list.reset();
        self.option_list.reset();
    }

    fn move_tab(&mut self, delta: isize) {
        let Some(index) = self.selected_index() else {
            return;
        };
        let target = index
            .saturating_add_signed(delta)
            .min(self.tabs.len().saturating_sub(1));
        self.select_tab(target);
    }

    fn move_highlight(&mut self, delta: isize) {
        // A key that reaches a tab before its first frame was meant for something else.
        if matches!(self.arming, Arming::Disarmed) {
            return;
        }
        let Some(count) = self.selected_tab().map(|tab| tab.options.len()) else {
            return;
        };
        if let Some(draft) = self.draft_mut() {
            draft.highlight = draft
                .highlight
                .saturating_add_signed(delta)
                .min(count.saturating_sub(1));
        }
        self.option_list.invalidate();
        self.option_list.follow_selection();
        self.restart_dwell_if_early();
    }

    /// A digit picks that option. On an armed tab it also answers with it, as Enter would; too
    /// early, it only moves the highlight and restarts the wait.
    fn digit(&mut self, digit: usize) -> Option<PanelOutcome<K>> {
        let count = self.selected_tab()?.options.len();
        // A tab nobody has seen drawn yet takes no choice: a digit that arrives before the first
        // frame was typed for something else.
        if matches!(self.arming, Arming::Disarmed) {
            return None;
        }
        if !(1..=count).contains(&digit) {
            self.restart_wait();
            return None;
        }
        if let Some(draft) = self.draft_mut() {
            draft.highlight = digit - 1;
            self.option_list.invalidate();
            self.option_list.follow_selection();
            if self.is_armed() {
                return self.commit();
            }
        }
        self.restart_dwell_if_early();
        None
    }

    /// A key that moves the choice or needs an armed tab arrived too soon. Starting the wait over means a burst of
    /// keys, a held Enter included, has to pause before anything commits.
    fn restart_dwell_if_early(&mut self) {
        if !self.is_armed() {
            self.restart_wait();
        }
    }

    /// Starts the wait of a drawn tab over, even one already over. A key that means nothing here
    /// may begin a Key Sequence, such as `<leader>1`, or end a message being typed.
    fn restart_wait(&mut self) {
        if matches!(self.arming, Arming::ShownAt(_)) {
            self.arming = Arming::ShownAt((self.clock)());
        }
    }

    fn commit(&mut self) -> Option<PanelOutcome<K>> {
        let tab = self.selected_tab()?;
        if !tab.state.accepts_commit() || tab.options.is_empty() {
            return None;
        }
        if !self.is_armed() {
            // review-decision: an Enter inside the dwell restarts the wait but does not restore a
            // highlight an earlier digit or arrow set — restoring would turn a chosen Deny into
            // Allow once. Reconsider if composer replies like "2" + Enter are seen answering prompts.
            self.restart_dwell_if_early();
            return None;
        }
        let key = tab.key;
        let draft = self.draft_mut()?.clone();
        // The tab is still `Open` in this panel until the adapter marks it sent, so the next
        // open tab is the first one after it.
        let next = self
            .selected_index()
            .filter(|_| !self.stay_on_commit)
            .and_then(|at| {
                self.tabs
                    .iter()
                    .enumerate()
                    .skip(at + 1)
                    .find(|(_, tab)| tab.state == TabState::Open)
                    .map(|(index, _)| index)
            });
        self.arming = Arming::Disarmed;
        if let Some(next) = next {
            self.select_tab(next);
        }
        Some(PanelOutcome::Commit {
            key,
            option: draft.highlight,
            note: draft.note().to_owned(),
        })
    }

    /// Edits the note by the keymap's editing keys. `on_key` takes Tab, plain Enter, PageUp,
    /// PageDown, Esc and Ctrl-C before this, so a note cannot rebind them.
    fn edit_note(&mut self, key: &KeyEvent) {
        self.editor.on_key(key);
        let note = self.editor.text();
        if let Some(draft) = self.draft_mut()
            && draft.note() != note
        {
            draft.notes.insert(draft.highlight, note);
            self.option_list.invalidate();
        }
    }

    /// Applies one key press. Enter acts only while armed and with no modifiers; digits and arrows
    /// move the highlight, and each one that arrives early restarts the wait.
    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> Option<PanelOutcome<K>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = key.modifiers.is_empty();
        match key.code {
            Key::Char('c' | 'C') if ctrl => Some(PanelOutcome::Interrupt),
            Key::Esc if self.editing => {
                self.set_editing(false);
                None
            }
            Key::Esc => Some(PanelOutcome::Interrupt),
            Key::Tab
                if plain
                    && self.footer_text.is_none()
                    && self.selected.is_some()
                    && !matches!(self.arming, Arming::Disarmed) =>
            {
                self.set_editing(!self.editing);
                None
            }
            Key::Enter if plain => self.commit(),
            Key::PageUp => {
                self.move_tab(-1);
                None
            }
            Key::PageDown => {
                self.move_tab(1);
                None
            }
            _ if self.editing => {
                self.edit_note(key);
                None
            }
            Key::Home => {
                self.body_list.scroll_to_start();
                None
            }
            Key::End => {
                self.body_list.scroll_to_end();
                None
            }
            Key::Up if ctrl => {
                self.body_list.scroll_page(false);
                None
            }
            Key::Down if ctrl => {
                self.body_list.scroll_page(true);
                None
            }
            Key::Left if plain => {
                self.move_tab(-1);
                None
            }
            Key::Right if plain => {
                self.move_tab(1);
                None
            }
            Key::Up if plain => {
                self.move_highlight(-1);
                None
            }
            Key::Char('p' | 'P') if ctrl => {
                self.move_highlight(-1);
                None
            }
            Key::Down if plain => {
                self.move_highlight(1);
                None
            }
            Key::Char('n' | 'N') if ctrl => {
                self.move_highlight(1);
                None
            }
            Key::Char(ch @ '1'..='9') if plain => self.digit(usize::from(ch as u8 - b'0')),
            _ => {
                self.restart_wait();
                None
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::Clock;
    use ratatui::Frame;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A clock the test moves by hand.
    pub(crate) fn test_clock() -> (Clock, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let shared = now.clone();
        (Arc::new(move || *shared.lock().unwrap()), now)
    }

    pub(crate) fn advance(now: &Arc<Mutex<Instant>>, by: Duration) {
        *now.lock().unwrap() += by;
    }

    /// The wait before each repeat of a key that stays down, for more than a second of repeats.
    pub(crate) fn held_key() -> impl Iterator<Item = Duration> {
        let repeats = std::iter::repeat_n(Duration::from_millis(33), 40);
        std::iter::once(Duration::from_millis(500)).chain(repeats)
    }

    /// Draws one frame of `width` x `height` and returns its rows with trailing blanks trimmed.
    pub(crate) fn rows(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
        terminal.draw(draw).expect("TestBackend never fails");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    pub(crate) fn shows(screen: &[String], text: &str) -> bool {
        screen.iter().any(|row| row.contains(text))
    }

    /// The keymap `Keymap::parse` builds when `[keybinds]` binds action `id` to `keys`.
    pub(crate) fn keymap_binding(
        id: &str,
        keys: &str,
    ) -> std::sync::Arc<miso_core::keymap::Keymap> {
        let table: toml::Table = [(id.to_owned(), toml::Value::String(keys.to_owned()))]
            .into_iter()
            .collect();
        std::sync::Arc::new(
            miso_core::keymap::Keymap::parse(Some(&table)).unwrap_or_else(|e| panic!("{e}")),
        )
    }
}

#[cfg(test)]
mod tests;
