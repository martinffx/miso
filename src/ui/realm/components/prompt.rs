//! The shared tabbed prompt panel: tabs, per-tab drafts, arming and key handling.
//!
//! [`PromptPanel`] is presentation state only. It knows no domain types: adapters give it tabs
//! keyed by `K` and map the [`PanelOutcome`] it returns back to commands. It never marks a tab
//! sent; the adapters set [`TabState`] from the prompt queue.

use crate::ui::component::ScrollList;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuirealm::event::NoUserEvent;

use super::composer::{COMPOSER_TEXT_ATTR, Composer};
use crate::ui::theme::UiTheme;
use crate::ui::views::text::{sanitize_terminal_text, wrap_words};
use ratatui::buffer::CellWidth;
use ratatui::style::Style;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Padding, Paragraph},
};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute};

/// Source of the current time. `Model` hands its own to the panels, so tests move time for all of them at once.
pub(crate) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The wall clock, for everything that is not a test.
pub(crate) fn system_clock() -> Clock {
    Arc::new(Instant::now)
}

/// How long Enter stays off after a tab is shown or a key moved the choice, so a keystroke already
/// on its way when the selection moved cannot land on a call nobody has had time to read.
const DWELL: Duration = Duration::from_millis(300);

/// Starts every body row, so the call reads as quoted text.
const BAR: &str = " │ ";
const BAR_WIDTH: usize = 3;

/// Indents an option's description and note under its label.
const DETAIL_INDENT: &str = "     ";
/// Blank cells inside the panel on its left and right; the rules stay full width.
const PANEL_PADDING: u16 = 2;
/// The most rows an open note takes; a longer note scrolls inside them.
const MAX_NOTE_ROWS: u16 = 3;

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
}

impl BodyLine {
    pub(crate) fn strong(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Strong,
            text: text.into(),
        }
    }

    pub(crate) fn muted(text: impl Into<String>) -> Self {
        Self {
            tone: Tone::Muted,
            text: text.into(),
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

/// Splits `line` into rows that break at words and are no wider than `width` as the terminal
/// draws them. [`wrap_words`] picks the breaks; each row is then re-measured the way ratatui
/// draws it: graphemes, each with its own cell width. A row measured any other way can be wider
/// than it looks (a base character plus U+FE0F, Lam+Alef, halfwidth katakana with a sound mark),
/// and ratatui then cuts it off at the edge, hiding its tail from a prompt that counts the row as
/// read. A grapheme wider than a whole row is never drawn by ratatui, so it is shown as escapes
/// instead. Spaces at a break stay on the row end and are not measured.
fn wrap_to_width(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    wrap_words(line, width)
        .into_iter()
        .flat_map(|row| {
            let text = row.trim_end_matches(' ');
            let spaces = &row[text.len()..];
            let mut parts = split_graphemes(text, width);
            if let Some(last) = parts.last_mut() {
                last.push_str(spaces);
            }
            parts
        })
        .collect()
}

/// Cuts `line` into rows of at most `width` cells, grapheme by grapheme.
fn split_graphemes(line: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut row_width = 0;
    for grapheme in Span::raw(line).styled_graphemes(Style::default()) {
        let symbol = grapheme.symbol;
        let shown = if usize::from(symbol.cell_width()) > width {
            symbol
                .chars()
                .map(|ch| format!("\\u{{{:04X}}}", u32::from(ch)))
                .collect::<String>()
        } else {
            symbol.to_owned()
        };
        // Escapes are ASCII, one cell each; anything else is measured as a whole grapheme.
        let step = if shown == symbol {
            usize::from(symbol.cell_width())
        } else {
            shown.len()
        };
        if row_width > 0 && row_width + step > width {
            rows.push(std::mem::take(&mut row));
            row_width = 0;
        }
        row.push_str(&shown);
        row_width += step;
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

fn wrapped_lines(text: &str, width: u16, style: ratatui::style::Style) -> Vec<Line<'static>> {
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_to_width(logical, usize::from(width)))
        .map(|line| Line::styled(line, style))
        .collect()
}

/// Like [`wrapped_lines`], but every row, the first included, starts with [`DETAIL_INDENT`], so a
/// description or note hangs under its option's label.
fn hanging_lines(text: &str, width: u16, style: ratatui::style::Style) -> Vec<Line<'static>> {
    let text_width = usize::from(width).saturating_sub(DETAIL_INDENT.len());
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_to_width(logical, text_width))
        .map(|row| Line::styled(format!("{DETAIL_INDENT}{row}"), style))
        .collect()
}

/// The message for one key press a mounted prompt took.
pub(crate) fn prompt_msg(
    key: &KeyEvent,
    event: impl FnOnce(&KeyEvent) -> Option<PromptEvent>,
) -> Option<crate::ui::realm::types::UiMsg> {
    let PromptEvent::Msg(msg) = event(key)?;
    Some(msg)
}

/// What an adapter hands the model after a key press.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PromptEvent {
    Msg(crate::ui::realm::types::UiMsg),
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
    theme: UiTheme,
    body_list: ScrollList,
    option_list: ScrollList,
    chip: String,
    tabs: Vec<PromptTab<K>>,
    selected: Option<K>,
    drafts: HashMap<K, Draft>,
    editor: Composer,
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
    /// A commit keeps the selected tab instead of moving to the next open one.
    stay_on_commit: bool,
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    pub(crate) fn new(theme: UiTheme, clock: Clock) -> Self {
        Self {
            clock,
            dwell: DWELL,
            body_list: ScrollList::default(),
            option_list: ScrollList::default(),
            theme: theme.clone(),
            chip: String::new(),
            tabs: Vec::new(),
            selected: None,
            drafts: HashMap::new(),
            editor: Composer::note_editor(theme),
            editing: false,
            arming: Arming::Disarmed,
            drawn: None,
            editor_label: None,
            editor_error: None,
            footer_text: None,
            stay_on_commit: false,
        }
    }

    /// A commit keeps the selected tab instead of moving to the next open one.
    // Unused until the /config panel adopts it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn staying_on_commit(mut self) -> Self {
        self.stay_on_commit = true;
        self
    }

    /// Labels the open editor (`{label}: `, `note` by default) and hangs `error` under it.
    // Unused until the /config panel adopts it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_editor(&mut self, label: Option<String>, error: Option<String>) {
        self.editor_label = label;
        self.editor_error = error;
        self.option_list.invalidate();
    }

    /// Replaces the footer text. With a footer set, Tab no longer opens the note editor.
    // Unused until the /config panel adopts it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn set_footer(&mut self, text: impl Into<String>) {
        self.footer_text = Some(text.into());
    }

    /// Sets the draft of tab `key` and opens the editor on that option, as Tab would.
    ///
    /// The editor takes typing at once, but a commit disarms the panel and Enter commits only
    /// once a draw has re-armed it and the dwell has passed (`without_dwell` in tests makes the
    /// draw alone enough). Until then Enter on the editor is inert.
    // Unused until the /config panel adopts it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn open_editor(&mut self, key: K, highlight: usize, text: String) {
        self.set_draft(key, highlight, text);
        if self.selected == Some(key) {
            self.set_editing(true);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_dwell(&mut self, dwell: Duration) {
        self.dwell = dwell;
    }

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

    /// Restyles the panel and its note editor. Drafts are kept.
    pub(crate) fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme.clone();
        self.editor = Composer::note_editor(theme);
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
        self.arming = Arming::Disarmed;
        self.drawn = None;
        self.load_note();
        self.body_list.reset();
        self.option_list.reset();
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
        self.editor.attr(
            Attribute::Custom(COMPOSER_TEXT_ATTR),
            AttrValue::String(note),
        );
        self.editor
            .attr(Attribute::Focus, AttrValue::Flag(self.editing));
    }

    fn set_editing(&mut self, editing: bool) {
        self.editing = editing;
        if editing {
            // The editor opens on the highlighted option's own note.
            self.load_note();
        }
        self.option_list.invalidate();
        self.editor.attr(Attribute::Focus, AttrValue::Flag(editing));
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
        if (1..=count).contains(&digit)
            && let Some(draft) = self.draft_mut()
        {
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
        if !self.is_armed() && matches!(self.arming, Arming::ShownAt(_)) {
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
            // Run once. Reconsider if composer replies like "2" + Enter are seen answering prompts.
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

    fn edit_note(&mut self, key: &KeyEvent) {
        self.editor.on(&Event::<NoUserEvent>::Keyboard(*key));
        let note = Composer::text_from_state(self.editor.state()).unwrap_or_default();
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
            Key::Char(ch @ '1'..='9') => {
                if plain {
                    self.digit(usize::from(ch as u8 - b'0'))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    /// One cell per call, the selected one filled. Arrows show there is more than one call.
    fn tab_strip(&self, width: u16) -> Line<'static> {
        let many = self.tabs.len() > 1;
        // The arrows and their padding take 4 cells.
        let width = usize::from(width).saturating_sub(if many { 4 } else { 0 });
        let selected = self.selected_index().unwrap_or(0);
        let cells: Vec<String> = self
            .tabs
            .iter()
            .map(|tab| {
                let marker = match tab.state {
                    TabState::Open => '□',
                    TabState::Sent => '…',
                    TabState::Answered => '✔',
                    TabState::Rejected(_) => '!',
                };
                sanitize_terminal_text(&format!(" {marker} {} ", tab.label))
            })
            .collect();
        // Drop leading tabs until the selected one fits, so it is never scrolled off.
        let cell_width = |text: &String| unicode_width::UnicodeWidthStr::width(text.as_str());
        let mut start = 0;
        while start < selected
            && cells[start..=selected]
                .iter()
                .map(cell_width)
                .sum::<usize>()
                + (selected - start)
                > width
        {
            start += 1;
        }
        let mut spans = Vec::new();
        if many {
            spans.push(Span::styled("← ", self.theme.secondary));
        }
        for (index, text) in cells.iter().enumerate().skip(start) {
            if index > start {
                spans.push(Span::raw(" "));
            }
            let style = if index == selected {
                self.theme.accent_reversed
            } else {
                self.theme.primary
            };
            spans.push(Span::styled(text.clone(), style));
        }
        if many {
            spans.push(Span::styled(" →", self.theme.secondary));
        }
        Line::from(spans)
    }

    /// The body's lines, the row to keep in view (always the top), and how many rows from the
    /// top identify the call and must be seen before the tab arms. Each row starts with the bar.
    fn body_lines(&self, width: u16) -> (Vec<Line<'static>>, usize, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0, 0);
        };
        let text_width = usize::from(width).saturating_sub(BAR_WIDTH).max(1);
        let barred = |rows: Vec<String>, style: Style| -> Vec<Line<'static>> {
            rows.into_iter()
                .map(|row| {
                    Line::from(vec![
                        Span::styled(BAR, self.theme.secondary),
                        Span::styled(row, style),
                    ])
                })
                .collect()
        };
        let status = match &tab.state {
            TabState::Open => None,
            TabState::Sent => Some("Sent; waiting for the agent."),
            TabState::Answered => Some("Answered."),
            TabState::Rejected(reason) => Some(reason.as_str()),
        };
        let mut lines = Vec::new();
        if let Some(status) = status {
            let rows = sanitize_terminal_text(status)
                .split('\n')
                .flat_map(|logical| wrap_to_width(logical, text_width))
                .collect();
            lines.extend(barred(rows, self.theme.secondary));
        }
        let mut required = lines.len();
        let logical_lines = tab.body.iter().flat_map(|line| {
            let style = match line.tone {
                Tone::Strong => self.theme.primary_bold,
                Tone::Muted => self.theme.secondary,
            };
            sanitize_terminal_text(&line.text)
                .split('\n')
                .map(|logical| (style, logical.to_owned()))
                .collect::<Vec<_>>()
        });
        for (index, (style, logical)) in logical_lines.enumerate() {
            let wrapped = wrap_to_width(&logical, text_width);
            if index < tab.required_lines {
                required += wrapped.len();
            }
            lines.extend(barred(wrapped, style));
        }
        (lines, 0, required)
    }

    fn banner_height(&self) -> u16 {
        u16::from(self.selected_tab().is_some_and(|tab| tab.banner.is_some()))
    }

    /// The option rows, the row of the highlighted label, and the row just past the highlighted
    /// option's label and description (where the note editor opens).
    fn option_lines(&self, width: u16) -> (Vec<Line<'static>>, usize, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0, 0);
        };
        let draft = self.selected.and_then(|key| self.drafts.get(&key));
        let highlight = draft.map_or(0, |draft| draft.highlight);
        let mut lines = Vec::new();
        let mut selected_row = 0;
        let mut selected_end = 0;
        for (index, option) in tab.options.iter().enumerate() {
            let selected = index == highlight;
            if selected {
                selected_row = lines.len();
            }
            let (style, marker) = if selected {
                (self.theme.accent_bold, "❯")
            } else {
                (self.theme.primary, " ")
            };
            lines.extend(wrapped_lines(
                &format!("{marker} {}. {}", index + 1, option.label),
                width,
                style,
            ));
            if let Some(description) = &option.description {
                lines.extend(hanging_lines(description, width, self.theme.secondary));
            }
            if selected {
                selected_end = lines.len();
            }
            if !(selected && self.editing)
                && let Some(note) = draft
                    .and_then(|draft| draft.notes.get(&index))
                    .filter(|n| !n.is_empty())
            {
                lines.extend(hanging_lines(
                    &format!("note: {note}"),
                    width,
                    self.theme.secondary,
                ));
            }
        }
        (lines, selected_row, selected_end)
    }

    /// The one-line footer: the keys, or why Enter is off while the call is not fully on screen.
    fn footer(&self, shown: bool) -> String {
        if !shown {
            return "Ctrl-↓: read the rest of the call before answering, or enlarge the terminal."
                .to_owned();
        }
        if let Some(text) = &self.footer_text {
            return text.clone();
        }
        let call = if self.tabs.len() > 1 {
            "←/→ call · "
        } else {
            ""
        };
        format!("{call}Tab note · Esc cancel")
    }

    /// Rows the panel needs at `width` to show its borders (the top one carries the chip), tab
    /// strip, spacers, the whole body, every option with its gaps, the note editor if open, and
    /// the footer. The caller caps it to
    /// the room it has.
    /// Rows the open note editor takes: one per line of the note, at least one, at most
    /// [`MAX_NOTE_ROWS`]; none when it is closed.
    fn note_rows(&self) -> u16 {
        if !self.editing {
            return 0;
        }
        let lines = Composer::line_count_from_state(self.editor.state()).unwrap_or(1);
        u16::try_from(lines.clamp(1, usize::from(MAX_NOTE_ROWS))).unwrap_or(MAX_NOTE_ROWS)
    }

    /// The error hung under the open editor, wrapped like a description.
    fn error_lines(&self, width: u16) -> Vec<Line<'static>> {
        match (&self.editor_error, self.editing) {
            (Some(error), true) => hanging_lines(error, width, self.theme.accent_bold),
            _ => Vec::new(),
        }
    }

    pub(crate) fn desired_height(&self, width: u16) -> u16 {
        let inner = width.saturating_sub(2 * PANEL_PADDING).max(1);
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let editor = self.note_rows();
        // Two borders, strip, three spacers and the footer.
        7u16.saturating_add(self.banner_height())
            .saturating_add(rows(self.body_lines(inner).0.len()))
            .saturating_add(rows(self.option_lines(inner).0.len()))
            .saturating_add(editor)
            .saturating_add(rows(self.error_lines(inner).len()))
    }

    /// Draws the panel in `area`, then arms it: the selected tab has been shown, so Enter
    /// may act on it.
    pub(crate) fn view(&mut self, frame: &mut Frame, area: Rect) {
        // A panel squeezed to nothing shows no call and no option, so it cannot be answered.
        if area.is_empty() {
            self.arming = Arming::Disarmed;
            return;
        }
        // The top rule carries the chip: `── chip ────`.
        let mut block = Block::default()
            .borders(Borders::TOP | Borders::BOTTOM)
            .padding(Padding::horizontal(PANEL_PADDING))
            .border_style(self.theme.accent_bold);
        if !self.chip.is_empty() {
            block = block.title(Line::styled(
                format!("── {} ", sanitize_terminal_text(&self.chip)),
                self.theme.accent_bold,
            ));
        }
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.is_empty() {
            self.arming = Arming::Disarmed;
            return;
        }

        // Rows are handed out in priority order; whatever is left over is the content.
        let mut left = inner.height;
        let mut take = |want: u16| {
            let got = want.min(left);
            left -= got;
            got
        };
        let strip_height = take(1);
        let footer_height = take(1);
        let banner_height = take(self.banner_height());
        let editor_height = take(self.note_rows());
        let rows = |count: usize| u16::try_from(count).unwrap_or(u16::MAX);
        let error_lines = self.error_lines(inner.width);
        let error_height = if editor_height > 0 {
            take(rows(error_lines.len()))
        } else {
            0
        };
        let content_height = left;
        // The lists are taken out of `self` while they rebuild, since building reads the rest.
        let mut option_list = std::mem::take(&mut self.option_list);
        let option_total = option_list.fit(inner.width, |width| {
            let (lines, selected_row, _) = self.option_lines(width);
            (lines, selected_row, 0)
        });
        self.option_list = option_list;
        let mut body_list = std::mem::take(&mut self.body_list);
        let body_total = body_list.fit(inner.width, |width| self.body_lines(width));
        self.body_list = body_list;

        // Spare rows go, in order, to the gap between body and options, the gap before the
        // footer and the gap after the strip. They only take rows the options and the whole body
        // do not need, so they never hide a row that identifies the call.
        let spare = content_height.saturating_sub(rows(option_total + body_total));
        let gap_after_body = u16::from(spare >= 1);
        let gap_before_footer = u16::from(spare >= 2);
        let gap_after_strip = u16::from(spare >= 3);
        let content_height = content_height - gap_after_body - gap_before_footer - gap_after_strip;
        let option_height = rows(option_total).min(content_height.saturating_sub(1));
        // Rows nobody needs sit under the options, not between the call and its options.
        let body_height = (content_height - option_height).min(rows(body_total));
        let unused = content_height - option_height - body_height;

        let mut y = inner.y;
        let mut row = |height: u16| {
            let rect = Rect::new(inner.x, y, inner.width, height);
            y += height;
            rect
        };
        if strip_height > 0 {
            frame.render_widget(
                Paragraph::new(self.tab_strip(inner.width)),
                row(strip_height),
            );
        }
        row(gap_after_strip);
        if banner_height > 0
            && let Some(banner) = self.selected_tab().and_then(|tab| tab.banner.as_deref())
        {
            frame.render_widget(
                Paragraph::new(sanitize_terminal_text(banner)).style(self.theme.accent_bold),
                row(banner_height),
            );
        }
        self.body_list.render(frame, row(body_height));
        row(gap_after_body);
        if editor_height > 0 {
            // The note opens under its option, indented to line up with the descriptions. The
            // options are not scrolled while it is open.
            let (lines, _, end) = self.option_lines(inner.width);
            let head = end.min(usize::from(option_height));
            let tail = (lines.len() - end).min(usize::from(option_height) - head);
            frame.render_widget(Paragraph::new(lines[..head].to_vec()), row(rows(head)));
            let editor = row(editor_height);
            let indent = DETAIL_INDENT.len() as u16;
            let label_text = format!(
                "{}: ",
                sanitize_terminal_text(self.editor_label.as_deref().unwrap_or("note"))
            );
            let label = label_text.chars().count() as u16;
            if editor.width > indent + label {
                frame.render_widget(
                    Paragraph::new(label_text).style(self.theme.secondary),
                    Rect::new(editor.x + indent, editor.y, label, 1),
                );
                self.editor.view(
                    frame,
                    Rect::new(
                        editor.x + indent + label,
                        editor.y,
                        editor.width - indent - label,
                        editor.height,
                    ),
                );
            }
            frame.render_widget(
                Paragraph::new(error_lines[..usize::from(error_height)].to_vec()),
                row(error_height),
            );
            frame.render_widget(
                Paragraph::new(lines[end..end + tail].to_vec()),
                row(rows(tail)),
            );
        } else {
            self.option_list.render(frame, row(option_height));
        }
        row(unused);
        row(gap_before_footer);

        // The tab arms once the options and the rows that identify the call have been on screen.
        let options_shown =
            option_height > 0 || self.selected_tab().is_none_or(|tab| tab.options.is_empty());
        // An armed tab whose options were pushed off the screen by a resize is not one the user
        // can answer from what they see: it waits until the options are drawn again.
        if !options_shown {
            self.arming = Arming::Disarmed;
        }
        let shown = matches!(self.arming, Arming::ShownAt(_))
            || (options_shown && self.body_list.has_seen_required());
        if footer_height > 0 {
            frame.render_widget(
                Paragraph::new(self.footer(shown)).style(self.theme.secondary),
                row(footer_height),
            );
        }
        if self.selected.is_some() && shown && matches!(self.arming, Arming::Disarmed) {
            self.arming = Arming::ShownAt((self.clock)());
        }
        self.drawn = self.selected;
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use ratatui::Frame;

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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::default_theme;
    use test_support::shows;
    use tuirealm::event::{Key, KeyEvent, KeyModifiers};

    fn tab(key: &'static str, state: TabState) -> PromptTab<&'static str> {
        PromptTab {
            key,
            label: key.to_owned(),
            required_lines: 0,
            banner: None,
            body: vec![BodyLine::strong(format!("body of {key}"))],
            options: ["one", "two", "three"]
                .map(|label| PromptOption {
                    label: label.to_owned(),
                    description: None,
                })
                .to_vec(),
            state,
        }
    }

    fn open(keys: &[&'static str]) -> Vec<PromptTab<&'static str>> {
        keys.iter().map(|key| tab(key, TabState::Open)).collect()
    }

    /// A panel over `keys`, drawn once so it is armed.
    fn armed(keys: &[&'static str]) -> PromptPanel<&'static str> {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(keys));
        panel.arm();
        panel
    }

    fn press(
        panel: &mut PromptPanel<&'static str>,
        code: Key,
        modifiers: KeyModifiers,
    ) -> Option<PanelOutcome<&'static str>> {
        panel.on_key(&KeyEvent { code, modifiers })
    }

    fn tap(panel: &mut PromptPanel<&'static str>, code: Key) -> Option<PanelOutcome<&'static str>> {
        press(panel, code, KeyModifiers::NONE)
    }

    fn commit(key: &'static str, option: usize) -> Option<PanelOutcome<&'static str>> {
        Some(PanelOutcome::Commit {
            key,
            option,
            note: String::new(),
        })
    }

    #[test]
    fn a_commit_disarms_and_the_keys_stay_inert_until_the_panel_is_armed_again() {
        let mut panel = armed(&["a", "b"]);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        assert_eq!(panel.selected(), Some("b"));

        assert_eq!(tap(&mut panel, Key::Enter), None);
        assert_eq!(tap(&mut panel, Key::Char('2')), None);

        panel.arm();
        assert_eq!(tap(&mut panel, Key::Char('2')), commit("b", 1));
    }

    #[test]
    fn a_new_panel_is_disarmed_until_it_is_drawn() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn an_armed_digit_commits_that_option() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Char('3')), commit("a", 2));
    }

    #[test]
    fn an_early_digit_only_highlights_and_enter_after_arming_commits_it() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        assert_eq!(tap(&mut panel, Key::Char('3')), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 2));
    }

    #[test]
    fn a_digit_in_the_note_editor_goes_to_the_note() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        assert_eq!(tap(&mut panel, Key::Char('2')), None);
        assert_eq!(
            tap(&mut panel, Key::Enter),
            Some(PanelOutcome::Commit {
                key: "a",
                option: 0,
                note: "2".into()
            })
        );
    }

    #[test]
    fn a_note_stays_on_the_option_it_was_written_on() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        tap(&mut panel, Key::Char('x'));
        tap(&mut panel, Key::Tab);
        tap(&mut panel, Key::Down);
        let rows = screen(&mut panel, 60, 24);
        let one = rows.iter().position(|r| r.contains("1. one")).unwrap();
        assert_eq!(rows[one + 1], "       note: x", "{rows:#?}");
        assert!(rows[one + 2].contains("❯ 2. two"), "{rows:#?}");
        // Option 2 has no note of its own, so none goes with it.
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
    }

    #[test]
    fn moving_back_to_a_noted_option_sends_its_note() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        tap(&mut panel, Key::Char('x'));
        tap(&mut panel, Key::Tab);
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Up);
        assert_eq!(
            tap(&mut panel, Key::Enter),
            Some(PanelOutcome::Commit {
                key: "a",
                option: 0,
                note: "x".into()
            })
        );
    }

    #[test]
    fn a_digit_past_the_last_option_changes_nothing() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Char('4')), None);
        assert_eq!(tap(&mut panel, Key::Char('9')), None);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn arrows_and_ctrl_n_p_move_the_highlight_within_the_options() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Down);
        press(&mut panel, Key::Char('n'), KeyModifiers::CONTROL);
        tap(&mut panel, Key::Down);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 2));

        panel.arm();
        tap(&mut panel, Key::Up);
        press(&mut panel, Key::Char('p'), KeyModifiers::CONTROL);
        tap(&mut panel, Key::Up);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn modified_enter_and_digits_do_nothing() {
        let mut panel = armed(&["a"]);
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
        ] {
            assert_eq!(press(&mut panel, Key::Enter, modifiers), None);
            assert_eq!(press(&mut panel, Key::Char('2'), modifiers), None);
        }
        // Nothing was selected by the modified digits, and the panel is still armed.
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn an_unbound_printable_key_does_nothing() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Char('j')), None);
        assert_eq!(press(&mut panel, Key::Char('A'), KeyModifiers::SHIFT), None);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn control_chords_do_nothing() {
        let mut panel = armed(&["a"]);
        assert_eq!(
            press(&mut panel, Key::Char('a'), KeyModifiers::CONTROL),
            None
        );
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn escape_and_ctrl_c_interrupt() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
        assert_eq!(
            press(&mut panel, Key::Char('c'), KeyModifiers::CONTROL),
            Some(PanelOutcome::Interrupt)
        );
    }

    #[test]
    fn escape_leaves_an_open_note_first_but_ctrl_c_interrupts_at_once() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        assert!(panel.is_editing());
        assert_eq!(
            press(&mut panel, Key::Char('c'), KeyModifiers::CONTROL),
            Some(PanelOutcome::Interrupt)
        );

        assert_eq!(tap(&mut panel, Key::Esc), None);
        assert!(!panel.is_editing());
        assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
    }

    #[test]
    fn moving_between_tabs_disarms_and_stops_at_the_ends() {
        let mut panel = armed(&["a", "b"]);
        tap(&mut panel, Key::Left);
        assert_eq!(panel.selected(), Some("a"));
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));

        let mut panel = armed(&["a", "b"]);
        tap(&mut panel, Key::Right);
        assert_eq!(panel.selected(), Some("b"));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        panel.arm();
        tap(&mut panel, Key::Right);
        assert_eq!(panel.selected(), Some("b"));
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
    }

    #[test]
    fn a_commit_moves_to_the_next_open_tab() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs(
            "chip",
            vec![
                tab("a", TabState::Open),
                tab("b", TabState::Sent),
                tab("c", TabState::Open),
            ],
        );
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        assert_eq!(panel.selected(), Some("c"));
    }

    #[test]
    fn a_sent_tab_cannot_be_committed_but_answered_and_rejected_ones_can() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab("a", TabState::Sent)]);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), None);

        // An answered tab can be answered again, and so can one the agent refused.
        for state in [TabState::Answered, TabState::Rejected("no".into())] {
            let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
            panel.set_tabs("chip", vec![tab("a", state)]);
            panel.arm();
            assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        }
    }

    #[test]
    fn a_reconcile_that_removes_the_selected_key_disarms_and_selects_the_next_tab() {
        let mut panel = armed(&["a", "b", "c"]);
        tap(&mut panel, Key::Right);
        panel.arm();
        assert_eq!(panel.selected(), Some("b"));

        panel.set_tabs("chip", open(&["a", "c"]));
        assert_eq!(panel.selected(), Some("c"));
        assert_eq!(tap(&mut panel, Key::Enter), None);

        // With nothing after it, the nearest earlier tab is chosen.
        panel.arm();
        panel.set_tabs("chip", open(&["a"]));
        assert_eq!(panel.selected(), Some("a"));
    }

    #[test]
    fn a_reconcile_that_keeps_the_selected_key_stays_armed() {
        let mut panel = armed(&["a", "b"]);
        panel.set_tabs("chip", open(&["a", "b", "c"]));
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn drafts_and_notes_survive_a_reconcile_for_surviving_keys() {
        let mut panel = armed(&["a", "b"]);
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Tab);
        for ch in "why".chars() {
            tap(&mut panel, Key::Char(ch));
        }
        tap(&mut panel, Key::Tab);

        panel.set_tabs("chip", open(&["a", "c"]));
        panel.arm();
        assert_eq!(
            tap(&mut panel, Key::Enter),
            Some(PanelOutcome::Commit {
                key: "a",
                option: 2,
                note: "why".into()
            })
        );
    }

    #[test]
    fn a_note_row_appears_once_the_editor_closes() {
        let mut panel = armed(&["a"]);
        screen(&mut panel, 80, 24);
        tap(&mut panel, Key::Tab);
        for ch in "why".chars() {
            tap(&mut panel, Key::Char(ch));
        }
        screen(&mut panel, 80, 24);
        tap(&mut panel, Key::Tab);
        let rows = screen(&mut panel, 80, 24);
        assert!(shows(&rows, "note: why"), "{rows:#?}");
    }

    #[test]
    fn set_editor_labels_the_open_editor_and_hangs_the_error_under_it() {
        let mut panel = armed(&["a"]);
        screen(&mut panel, 80, 24);
        tap(&mut panel, Key::Tab);
        let before = panel.desired_height(80);
        panel.set_editor(Some("max agents".into()), Some("not a number".into()));
        assert_eq!(panel.desired_height(80), before + 1);
        let rows = screen(&mut panel, 80, 24);
        assert!(shows(&rows, "       max agents:"), "{rows:#?}");
        assert!(shows(&rows, "       not a number"), "{rows:#?}");
        assert!(!shows(&rows, "note: "), "{rows:#?}");

        // Saved notes keep their own label once the editor closes.
        for ch in "5".chars() {
            tap(&mut panel, Key::Char(ch));
        }
        tap(&mut panel, Key::Esc);
        let rows = screen(&mut panel, 80, 24);
        assert!(shows(&rows, "note: 5"), "{rows:#?}");
        assert!(!shows(&rows, "not a number"), "{rows:#?}");
    }

    #[test]
    fn open_editor_after_a_commit_commits_the_typed_text_once_drawn() {
        let mut panel = armed(&["a"]).staying_on_commit();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        panel.open_editor("a", 1, "4".into());
        assert!(panel.is_editing());
        // Disarmed: typing lands in the editor but Enter is inert until a draw re-arms.
        tap(&mut panel, Key::Char('2'));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        screen(&mut panel, 80, 24);
        assert_eq!(
            tap(&mut panel, Key::Enter),
            Some(PanelOutcome::Commit {
                key: "a",
                option: 1,
                note: "42".into()
            })
        );
    }

    #[test]
    fn staying_on_commit_keeps_the_selected_tab() {
        let mut panel = PromptPanel::new(default_theme(), system_clock())
            .without_dwell()
            .staying_on_commit();
        panel.set_tabs("chip", open(&["a", "b"]));
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        assert_eq!(panel.selected(), Some("a"));
    }

    #[test]
    fn a_custom_footer_replaces_the_keys_and_tab_no_longer_opens_the_editor() {
        let mut panel = armed(&["a"]);
        panel.set_footer("Enter save · Esc close");
        let rows = screen(&mut panel, 80, 24);
        assert!(shows(&rows, "Enter save · Esc close"), "{rows:#?}");
        assert!(!shows(&rows, "Tab note"), "{rows:#?}");
        tap(&mut panel, Key::Tab);
        assert!(!panel.is_editing());
    }

    #[test]
    fn each_tab_keeps_its_own_highlight_and_note() {
        let mut panel = armed(&["a", "b"]);
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Right);
        panel.arm();
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Left);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
        // The commit moved on to "b", which kept its own highlight.
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 2));
    }

    #[test]
    fn typing_in_the_note_editor_does_not_type_through_or_select() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Tab), None);
        for ch in "j2".chars() {
            assert_eq!(tap(&mut panel, Key::Char(ch)), None);
        }
        assert_eq!(
            tap(&mut panel, Key::Enter),
            Some(PanelOutcome::Commit {
                key: "a",
                option: 0,
                note: "j2".into()
            })
        );
    }

    #[test]
    fn escape_leaves_the_note_editor_before_it_interrupts() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        assert_eq!(tap(&mut panel, Key::Esc), None);
        assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
    }

    #[test]
    fn an_empty_panel_ignores_every_key_but_the_interrupts() {
        let mut panel =
            PromptPanel::<&'static str>::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", Vec::new());
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), None);
        assert_eq!(tap(&mut panel, Key::Char('1')), None);
        assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
    }

    fn screen(panel: &mut PromptPanel<&'static str>, width: u16, height: u16) -> Vec<String> {
        test_support::rows(width, height, |frame| {
            panel.view(frame, frame.area());
        })
    }

    fn long_body(key: &'static str, lines: usize) -> PromptTab<&'static str> {
        let mut tab = tab(key, TabState::Open);
        tab.body = vec![BodyLine::strong(
            (0..lines)
                .map(|line| format!("command line {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        )];
        tab
    }

    #[test]
    fn the_footer_and_the_options_stay_visible_at_80_by_24() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs(
            "Run shell",
            vec![long_body("a", 60), tab("b", TabState::Open)],
        );

        let screen = screen(&mut panel, 80, 24);
        for text in [
            "Run shell",
            "1. one",
            "2. two",
            "3. three",
            "Esc cancel",
            "command line 0",
        ] {
            assert!(shows(&screen, text), "{text} missing from {screen:#?}");
        }
        assert!(!shows(&screen, "command line 59"));
    }

    #[test]
    fn a_long_option_wraps_and_the_selection_scrolls_into_view() {
        let mut tab = tab("a", TabState::Open);
        tab.options = (1..=8)
            .map(|index| PromptOption {
                label: format!("choice {index} {}", "word ".repeat(30)),
                description: Some("describes it".into()),
            })
            .collect();
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        panel.arm();

        assert!(shows(&screen(&mut panel, 40, 14), "1. choice 1"));
        for _ in 0..7 {
            tap(&mut panel, Key::Down);
        }
        let scrolled = screen(&mut panel, 40, 14);
        assert!(shows(&scrolled, "8. choice 8"), "{scrolled:#?}");
        assert!(!shows(&scrolled, "1. choice 1"));
        assert!(shows(&scrolled, "Esc cancel"));
    }

    #[test]
    fn the_tab_strip_marks_answered_and_unanswered_tabs() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs(
            "chip",
            vec![
                tab("first", TabState::Answered),
                tab("second", TabState::Open),
                tab("third", TabState::Sent),
            ],
        );
        let screen = screen(&mut panel, 80, 24);
        assert!(shows(&screen, "✔ first"), "{screen:#?}");
        assert!(shows(&screen, "□ second"));
        assert!(shows(&screen, "… third"));
    }

    #[test]
    fn a_single_tab_shows_its_cell_without_arrows_or_the_call_key() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["only"]));
        let screen = screen(&mut panel, 80, 24);
        assert!(shows(&screen, " □ only"), "{screen:#?}");
        assert!(!shows(&screen, "←"), "{screen:#?}");
        assert!(!shows(&screen, "→"), "{screen:#?}");
        assert!(!shows(&screen, "←/→"), "{screen:#?}");
    }

    fn cell_at(buf: &ratatui::buffer::Buffer, text: &str) -> ratatui::buffer::Cell {
        let width = buf.area.width;
        for y in 0..buf.area.height {
            let row: String = (0..width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect();
            if let Some(byte) = row.find(text) {
                let x = u16::try_from(row[..byte].chars().count()).unwrap();
                return buf[(x, y)].clone();
            }
        }
        panic!("{text:?} not drawn");
    }

    fn buffer(
        panel: &mut PromptPanel<&'static str>,
        width: u16,
        height: u16,
    ) -> ratatui::buffer::Buffer {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| panel.view(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn only_the_selected_tab_cell_is_reversed() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["first", "second"]));
        let buf = buffer(&mut panel, 80, 24);
        assert!(
            cell_at(&buf, "first")
                .modifier
                .contains(ratatui::style::Modifier::REVERSED)
        );
        assert!(
            !cell_at(&buf, "second")
                .modifier
                .contains(ratatui::style::Modifier::REVERSED)
        );
    }

    #[test]
    fn many_tabs_show_arrows_and_the_call_key_and_the_footer_is_one_line() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a", "b"]));
        let screen = screen(&mut panel, 80, 24);
        assert!(shows(&screen, "← "), "{screen:#?}");
        assert!(shows(&screen, " →"), "{screen:#?}");
        let footer: Vec<_> = screen
            .iter()
            .filter(|row| row.contains("Esc cancel"))
            .collect();
        assert_eq!(footer.len(), 1, "{screen:#?}");
        assert!(footer[0].contains("←/→ call · Tab note · Esc cancel"));
    }

    #[test]
    fn the_chip_is_the_title_of_the_top_rule_and_has_no_row_of_its_own() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("Approve · reviewer", open(&["a"]));
        let screen = screen(&mut panel, 40, 24);
        assert_eq!(
            screen[0],
            format!("── Approve · reviewer {}", "─".repeat(18)),
            "{screen:#?}"
        );
        assert!(screen[1].contains("□ a"), "{screen:#?}");
        assert_eq!(
            screen.iter().filter(|row| row.contains("Approve")).count(),
            1,
            "{screen:#?}"
        );
        assert_eq!(screen[23], "─".repeat(40), "{screen:#?}");
    }

    fn described(key: &'static str) -> PromptTab<&'static str> {
        let mut tab = tab(key, TabState::Open);
        tab.options[1].description = Some("explains the second choice at some length".into());
        tab
    }

    #[test]
    fn a_long_prose_body_wraps_at_words() {
        let mut tab = tab("a", TabState::Open);
        tab.body = vec![BodyLine::strong(
            "alpha bravo charlie delta echo foxtrot golf hotel",
        )];
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        let screen = screen(&mut panel, 27, 24);
        let body: Vec<_> = screen
            .iter()
            .filter(|row| row.starts_with("   │ "))
            .collect();
        assert_eq!(
            body,
            [
                "   │ alpha bravo charlie",
                "   │ delta echo foxtrot",
                "   │ golf hotel"
            ]
        );
    }

    #[test]
    fn a_long_description_wraps_at_words_with_the_indent_on_every_row() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![described("a")]);
        let screen = screen(&mut panel, 34, 24);
        let at = screen
            .iter()
            .position(|row| row.contains("2. two"))
            .expect("option drawn");
        assert_eq!(screen[at + 1], "       explains the second", "{screen:#?}");
        assert_eq!(
            screen[at + 2],
            "       choice at some length",
            "{screen:#?}"
        );
    }

    #[test]
    fn options_sit_on_consecutive_rows_with_their_descriptions() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![described("a")]);
        let rows = screen(&mut panel, 80, 24);
        let one = rows.iter().position(|r| r.contains("1. one")).unwrap();
        assert!(rows[one + 1].contains("2. two"), "{rows:#?}");
        assert!(rows[one + 2].contains("explains"), "{rows:#?}");
        assert!(rows[one + 3].contains("3. three"), "{rows:#?}");
    }

    #[test]
    fn the_note_editor_sits_between_the_selected_option_and_the_next() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        for ch in "why".chars() {
            tap(&mut panel, Key::Char(ch));
        }
        let screen = screen(&mut panel, 60, 24);
        let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
        // A one-line note takes one labelled row, and the next option follows at once.
        assert_eq!(screen[one + 1], "       note: why", "{screen:#?}");
        assert!(screen[one + 2].contains("2. two"), "{screen:#?}");
    }

    #[test]
    fn a_note_under_a_described_option_is_followed_by_the_next_option() {
        let mut tab = open(&["a"]).remove(0);
        for option in &mut tab.options {
            option.description = Some(format!("about {}", option.label));
        }
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        panel.arm();
        let closed = panel.desired_height(60);
        tap(&mut panel, Key::Tab);
        tap(&mut panel, Key::Char('x'));
        assert_eq!(panel.desired_height(60), closed + 1);

        let screen = screen(&mut panel, 60, 30);
        let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
        assert_eq!(
            &screen[one + 1..=one + 3],
            ["       about one", "       note: x", "    2. two"],
            "{screen:#?}"
        );
    }

    #[test]
    fn a_three_line_note_takes_three_rows() {
        let mut panel = armed(&["a"]);
        tap(&mut panel, Key::Tab);
        let closed = panel.desired_height(60);
        tap(&mut panel, Key::Char('a'));
        press(&mut panel, Key::Enter, KeyModifiers::SHIFT);
        tap(&mut panel, Key::Char('b'));
        press(&mut panel, Key::Enter, KeyModifiers::SHIFT);
        tap(&mut panel, Key::Char('c'));
        assert_eq!(panel.desired_height(60), closed + 2, "1 row grew to 3");
        let screen = screen(&mut panel, 60, 24);
        let one = screen.iter().position(|r| r.contains("1. one")).unwrap();
        assert!(screen[one + 4].contains("2. two"), "{screen:#?}");
    }

    #[test]
    fn body_rows_start_with_the_bar() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 2, 1)]);
        let screen = screen(&mut panel, 40, 24);
        assert!(screen.iter().any(|row| row == "   │ row 0"), "{screen:#?}");
        assert!(screen.iter().any(|row| row == "   │ row 1"), "{screen:#?}");
    }

    #[test]
    fn the_selected_option_is_accent_and_the_others_are_not_bold() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        let buf = buffer(&mut panel, 80, 24);
        let theme = default_theme();
        let selected = cell_at(&buf, "❯ 1. one");
        assert_eq!(selected.fg, theme.accent_bold.fg.unwrap_or_default());
        assert!(selected.modifier.contains(ratatui::style::Modifier::BOLD));
        let other = cell_at(&buf, "  2. two");
        assert!(!other.modifier.contains(ratatui::style::Modifier::BOLD));
    }

    #[test]
    fn spacers_collapse_on_a_short_terminal_while_the_options_stay() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        let tall = screen(&mut panel, 80, 24);
        let blanks = |rows: &[String]| {
            rows[1..rows.len() - 1]
                .iter()
                .filter(|r| r.is_empty())
                .count()
        };
        assert!(blanks(&tall) >= 3, "{tall:#?}");

        // strip, body, 3 options and the footer, with no spare row.
        let short = screen(&mut panel, 80, 8);
        assert_eq!(blanks(&short), 0, "{short:#?}");
        for text in ["1. one", "2. two", "3. three", "body of a", "Tab note"] {
            assert!(shows(&short, text), "{text} missing from {short:#?}");
        }
    }

    #[test]
    fn a_rejected_tab_shows_why() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs(
            "chip",
            vec![tab("a", TabState::Rejected("could not save".into()))],
        );
        assert!(shows(&screen(&mut panel, 80, 24), "could not save"));
    }

    #[test]
    fn terminal_control_text_is_not_drawn() {
        let mut tab = tab("a", TabState::Open);
        tab.body = vec![BodyLine::strong("ls \u{1b}[31mred")];
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        let screen = screen(&mut panel, 80, 24);
        // The drawing layer would drop the escape byte on its own, so the leftover `[31m` is what
        // shows that the whole sequence was stripped.
        assert!(shows(&screen, "ls red"), "{screen:#?}");
        assert!(!shows(&screen, "[31m"), "{screen:#?}");
    }

    #[test]
    fn view_arms_the_panel_so_the_next_enter_commits() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        assert_eq!(tap(&mut panel, Key::Enter), None);

        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_panel_with_no_room_does_not_arm() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 2);
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn the_body_scrolls_with_home_end_and_ctrl_arrows() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![long_body("a", 60)]);
        assert!(shows(&screen(&mut panel, 80, 24), "command line 0"));

        tap(&mut panel, Key::End);
        let end = screen(&mut panel, 80, 24);
        assert!(shows(&end, "command line 59"), "{end:#?}");
        assert!(!shows(&end, "command line 0"));

        tap(&mut panel, Key::Home);
        assert!(shows(&screen(&mut panel, 80, 24), "command line 0"));
        press(&mut panel, Key::Down, KeyModifiers::CONTROL);
        let scrolled = screen(&mut panel, 80, 24);
        assert!(!shows(&scrolled, "command line 0"), "{scrolled:#?}");
        assert!(shows(&scrolled, "command line 17"), "{scrolled:#?}");
    }

    /// A tab with `lines` body lines of which the first `required` must be seen before it arms.
    fn tab_with(key: &'static str, lines: usize, required: usize) -> PromptTab<&'static str> {
        let mut tab = tab(key, TabState::Open);
        tab.body = vec![BodyLine::strong(
            (0..lines)
                .map(|line| format!("row {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        )];
        tab.required_lines = required;
        tab
    }

    #[test]
    fn enter_is_inert_while_the_required_rows_are_cut_off() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);

        let screen = screen(&mut panel, 80, 12);
        assert!(!shows(&screen, "row 9"), "{screen:#?}");
        assert!(shows(&screen, "read the rest"), "{screen:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), None);
        assert_eq!(tap(&mut panel, Key::Char('2')), None);
    }

    #[test]
    fn scrolling_through_the_required_rows_arms_the_panel() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
        screen(&mut panel, 80, 12);
        assert_eq!(tap(&mut panel, Key::Enter), None);

        let mut committed = None;
        for _ in 0..12 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            let screen = screen(&mut panel, 80, 12);
            if shows(&screen, "row 9") {
                committed = tap(&mut panel, Key::Enter);
                break;
            }
        }
        assert_eq!(committed, commit("a", 0));
    }

    #[test]
    fn jumping_to_the_end_does_not_count_as_reading_the_start() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
        screen(&mut panel, 80, 12);

        tap(&mut panel, Key::End);
        let screen = screen(&mut panel, 80, 12);
        assert!(shows(&screen, "row 39"), "{screen:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn required_rows_that_fit_arm_on_the_first_draw() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 40, 5)]);
        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_panel_too_short_to_show_any_body_never_arms() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 10, 3)]);
        screen(&mut panel, 80, 5);
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn the_banner_stays_pinned_while_the_body_scrolls() {
        let mut tab = tab_with("a", 40, 3);
        tab.banner = Some("Careful: this runs unsandboxed".into());
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);

        assert!(shows(&screen(&mut panel, 80, 16), "Careful"));
        tap(&mut panel, Key::End);
        let scrolled = screen(&mut panel, 80, 16);
        assert!(shows(&scrolled, "Careful"), "{scrolled:#?}");
        assert!(shows(&scrolled, "row 39"));
    }

    /// A clock the test moves by hand.
    fn test_clock() -> (Clock, std::sync::Arc<std::sync::Mutex<std::time::Instant>>) {
        let now = std::sync::Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
        let shared = now.clone();
        (std::sync::Arc::new(move || *shared.lock().unwrap()), now)
    }

    fn advance(now: &std::sync::Arc<std::sync::Mutex<std::time::Instant>>, by: Duration) {
        *now.lock().unwrap() += by;
    }

    const DWELL: Duration = Duration::from_millis(300);

    #[test]
    fn enter_waits_out_the_dwell_after_the_tab_is_first_drawn() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        advance(&now, DWELL - Duration::from_millis(1));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        // The early Enter restarted the wait, so the original deadline no longer counts.
        advance(&now, Duration::from_millis(1));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn enter_acts_once_the_dwell_has_passed_untouched() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_commit_that_advances_to_the_next_tab_restarts_the_dwell() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a", "b"]));
        screen(&mut panel, 80, 24);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));

        // The next tab is drawn at once, but a second Enter a frame later is still too early.
        screen(&mut panel, 80, 24);
        advance(&now, Duration::from_millis(16));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
    }

    #[test]
    fn a_snapshot_that_moves_the_selection_restarts_the_dwell() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a", "b"]));
        screen(&mut panel, 80, 24);
        advance(&now, DWELL);

        // The agent drops the selected call: the selection moves to "b" without a keystroke.
        panel.set_tabs("chip", open(&["b"]));
        screen(&mut panel, 80, 24);
        advance(&now, Duration::from_millis(16));
        assert_eq!(panel.selected(), Some("b"));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 0));
    }

    #[test]
    fn a_window_smaller_than_the_scroll_step_can_still_be_read_through() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab_with("a", 40, 10)]);
        // So small that the body window is one or two rows, less than the 3-row step.
        screen(&mut panel, 80, 9);

        let mut committed = None;
        for _ in 0..30 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            let screen = screen(&mut panel, 80, 9);
            if shows(&screen, "row 9") {
                committed = tap(&mut panel, Key::Enter);
                break;
            }
        }
        assert_eq!(committed, commit("a", 0));
    }

    /// A tab whose only body line is `words` words long, ending in `TAIL`, all of it required.
    fn one_long_line(key: &'static str, words: usize) -> PromptTab<&'static str> {
        let mut tab = tab(key, TabState::Open);
        tab.body = vec![BodyLine::strong(
            (0..words)
                .map(|word| format!("w{word:04}"))
                .chain(["TAIL".to_owned()])
                .collect::<Vec<_>>()
                .join(" "),
        )];
        tab.required_lines = 1;
        tab
    }

    #[test]
    fn a_long_wrapped_line_cannot_arm_before_its_tail_was_drawn() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![one_long_line("a", 400)]);

        let first = screen(&mut panel, 80, 28);
        assert!(!shows(&first, "TAIL"), "{first:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), None);

        let mut committed = None;
        let mut tail_drawn = false;
        for _ in 0..60 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            let drawn = screen(&mut panel, 80, 28);
            tail_drawn = shows(&drawn, "TAIL");
            committed = tap(&mut panel, Key::Enter);
            if committed.is_some() {
                break;
            }
        }
        assert!(tail_drawn, "armed before the tail was on screen");
        assert_eq!(committed, commit("a", 0));
    }

    #[test]
    fn widening_mid_read_does_not_credit_rows_that_were_never_drawn() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![one_long_line("a", 90)]);
        screen(&mut panel, 30, 9);
        for _ in 0..3 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            screen(&mut panel, 30, 9);
        }

        let wide = screen(&mut panel, 200, 9);
        assert!(!shows(&wide, "TAIL"), "{wide:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn a_digit_inside_the_dwell_moves_the_highlight_and_waits_for_a_pause() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a", "b"]));
        screen(&mut panel, 80, 24);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
        screen(&mut panel, 80, 24);

        advance(&now, Duration::from_millis(150));
        assert_eq!(tap(&mut panel, Key::Char('2')), None);
        advance(&now, Duration::from_millis(170));
        // 320 ms after the tab was drawn, but only 170 after the digit: still too soon.
        assert_eq!(tap(&mut panel, Key::Enter), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 1));
    }

    #[test]
    fn an_arrow_inside_the_dwell_restarts_it_like_a_digit() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        advance(&now, DWELL - Duration::from_millis(1));
        tap(&mut panel, Key::Down);
        advance(&now, Duration::from_millis(1));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
    }

    #[test]
    fn a_page_of_scrolling_is_the_height_of_the_body_window() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![one_long_line("a", 3000)]);
        screen(&mut panel, 80, 28);

        let mut presses = 0;
        let mut committed = None;
        while committed.is_none() && presses < 40 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            screen(&mut panel, 80, 28);
            presses += 1;
            committed = tap(&mut panel, Key::Enter);
        }
        assert_eq!(committed, commit("a", 0));
        // About 230 wrapped rows in a window of roughly 18: a few pages, not one per 3 rows.
        assert!(presses <= 16, "took {presses} presses");
    }

    #[test]
    fn an_armed_tab_whose_options_are_no_longer_drawn_is_disarmed_until_they_are() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        let cramped = screen(&mut panel, 40, 5);
        assert!(!shows(&cramped, "Tab note"), "{cramped:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), None);

        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn narrowing_an_armed_tab_keeps_the_key_footer_and_the_commit() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![one_long_line("a", 40)]);
        screen(&mut panel, 200, 14);
        assert!(shows(&screen(&mut panel, 200, 14), "Tab note"));

        let narrow = screen(&mut panel, 30, 12);
        assert!(shows(&narrow, "Tab note"), "{narrow:#?}");
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_row_of_emoji_with_variation_selectors_is_wrapped_by_how_it_is_drawn() {
        let mut tab = tab("a", TabState::Open);
        tab.body = vec![BodyLine::strong(format!(
            "echo {} TAIL",
            "\u{2764}\u{fe0f}".repeat(60)
        ))];
        tab.required_lines = 1;
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", vec![tab]);
        screen(&mut panel, 80, 28);

        let mut committed = None;
        let mut tail_drawn = false;
        for _ in 0..20 {
            press(&mut panel, Key::Down, KeyModifiers::CONTROL);
            tail_drawn |= shows(&screen(&mut panel, 80, 28), "TAIL");
            committed = tap(&mut panel, Key::Enter);
            if committed.is_some() {
                break;
            }
        }
        assert!(tail_drawn, "armed with the tail of the row never drawn");
        assert_eq!(committed, commit("a", 0));
    }

    #[test]
    fn a_digit_before_the_first_frame_chooses_nothing() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));

        assert_eq!(tap(&mut panel, Key::Char('2')), None);
        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn rows_of_text_that_draw_wider_than_they_measure_are_wrapped_by_how_they_are_drawn() {
        // Lam+Alef and halfwidth katakana with a sound mark are measured narrower as strings
        // than the terminal draws them, one grapheme at a time.
        for unit in ["\u{644}\u{627}", "\u{ff76}\u{ff9e}"] {
            let mut tab = tab("a", TabState::Open);
            tab.body = vec![BodyLine::strong(format!("echo {} TAIL", unit.repeat(60)))];
            tab.required_lines = 1;
            let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
            panel.set_tabs("chip", vec![tab]);
            screen(&mut panel, 80, 28);

            let mut committed = None;
            let mut tail_drawn = false;
            for _ in 0..30 {
                press(&mut panel, Key::Down, KeyModifiers::CONTROL);
                tail_drawn |= shows(&screen(&mut panel, 80, 28), "TAIL");
                committed = tap(&mut panel, Key::Enter);
                if committed.is_some() {
                    break;
                }
            }
            assert!(tail_drawn, "{unit:?}: armed with the tail never drawn");
            assert_eq!(committed, commit("a", 0));
        }
    }

    #[test]
    fn arrows_and_tab_before_the_first_frame_do_nothing() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));

        tap(&mut panel, Key::Down);
        tap(&mut panel, Key::Tab);
        assert!(!panel.is_editing());
        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_prompt_squeezed_to_nothing_is_disarmed() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 24);

        for height in [0, 1, 2] {
            screen(&mut panel, 80, height);
            assert_eq!(tap(&mut panel, Key::Enter), None, "height {height}");
            screen(&mut panel, 80, 24);
        }
    }

    #[test]
    fn a_tab_is_drawn_once_a_frame_has_shown_it() {
        let mut panel = PromptPanel::new(default_theme(), system_clock()).without_dwell();
        panel.set_tabs("chip", open(&["a"]));
        assert!(!panel.is_drawn());
        screen(&mut panel, 80, 24);
        assert!(panel.is_drawn());
    }

    #[test]
    fn a_held_enter_never_commits_until_it_pauses() {
        let (clock, now) = test_clock();
        let mut panel = PromptPanel::new(default_theme(), clock);
        panel.set_tabs("chip", open(&["a", "b", "c"]));
        screen(&mut panel, 80, 24);

        for _ in 0..30 {
            advance(&now, Duration::from_millis(33));
            assert_eq!(tap(&mut panel, Key::Enter), None);
            screen(&mut panel, 80, 24);
        }
        advance(&now, DWELL);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }
}
