//! The shared tabbed prompt panel: tabs, per-tab drafts, arming and key handling.
//!
//! [`PromptPanel`] is presentation state only. It knows no domain types: adapters give it tabs
//! keyed by `K` and map the [`PanelOutcome`] it returns back to commands. It never marks a tab
//! sent; the adapters set [`TabState`] from the prompt queue.

// Nothing mounts the panel until the permission and question adapters land (T8, T9).
#![allow(dead_code)]

use std::collections::HashMap;
use std::hash::Hash;

use super::composer::{COMPOSER_TEXT_ATTR, Composer};
use crate::agent::protocol::AgentEvent;
use crate::ui::realm::projection::wrap_logical_line;
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::theme::UiTheme;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute};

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

/// One tab. `label` and `body` are already sanitized by the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptTab<K> {
    pub key: K,
    pub label: String,
    pub body: String,
    pub options: Vec<PromptOption>,
    pub state: TabState,
}

/// What a key press asks of the adapter. Nothing else leaves the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PanelOutcome<K> {
    /// The user chose option `option` on tab `key`, with the note typed for that tab.
    Commit {
        key: K,
        option: usize,
        note: String,
    },
    Interrupt,
    /// A printable key the panel does not bind; the caller types it into the composer.
    TypeThrough(char),
}

/// Wrapped lines drawn through a scrolling window, rebuilt only when the width changes or the
/// owner calls [`ScrollList::invalidate`]. The window follows a selected row once after
/// [`ScrollList::follow_selection`], so manual scrolling is not undone on every frame.
#[derive(Default)]
pub(crate) struct ScrollList {
    wrapped: Option<(u16, Vec<Line<'static>>, usize)>,
    scroll: usize,
    follow: bool,
}

impl ScrollList {
    /// Drops the cached lines so the next [`ScrollList::fit`] rebuilds them.
    pub(crate) fn invalidate(&mut self) {
        self.wrapped = None;
    }

    /// Starts from the top, then brings the selected row into view on the next draw.
    pub(crate) fn reset(&mut self) {
        self.wrapped = None;
        self.scroll = 0;
        self.follow = true;
    }

    pub(crate) fn follow_selection(&mut self) {
        self.follow = true;
    }

    pub(crate) fn scroll_to_start(&mut self) {
        self.scroll = 0;
        self.follow = false;
    }

    pub(crate) fn scroll_to_end(&mut self) {
        self.scroll = usize::MAX;
        self.follow = false;
    }

    pub(crate) fn scroll_by(&mut self, delta: isize) {
        self.scroll = self.scroll.saturating_add_signed(delta);
        self.follow = false;
    }

    /// Builds the lines for `width` if they are not cached, and returns how many there are.
    /// `build` returns the lines and the row to keep in view.
    pub(crate) fn fit(
        &mut self,
        width: u16,
        build: impl FnOnce(u16) -> (Vec<Line<'static>>, usize),
    ) -> usize {
        if self
            .wrapped
            .as_ref()
            .is_none_or(|(cached, _, _)| *cached != width)
        {
            let (lines, selected_row) = build(width);
            self.wrapped = Some((width, lines, selected_row));
        }
        self.wrapped.as_ref().map_or(0, |(_, lines, _)| lines.len())
    }

    /// Draws the cached lines in `area`. Call [`ScrollList::fit`] first.
    pub(crate) fn render(&mut self, frame: &mut Frame, area: Rect) {
        let Some((_, lines, selected_row)) = &self.wrapped else {
            return;
        };
        let height = usize::from(area.height);
        if self.follow && height > 0 {
            if *selected_row < self.scroll {
                self.scroll = *selected_row;
            } else if *selected_row >= self.scroll + height {
                self.scroll = selected_row.saturating_sub(height - 1);
            }
            self.follow = false;
        }
        self.scroll = self.scroll.min(lines.len().saturating_sub(height));
        let visible: Vec<Line<'static>> = lines
            .iter()
            .skip(self.scroll)
            .take(height)
            .cloned()
            .collect();
        frame.render_widget(Paragraph::new(visible), area);
    }
}

fn wrapped_lines(text: &str, width: u16, style: ratatui::style::Style) -> Vec<Line<'static>> {
    sanitize_terminal_text(text)
        .split('\n')
        .flat_map(|logical| wrap_logical_line(logical, usize::from(width)))
        .map(|line| Line::styled(line, style))
        .collect()
}

/// Forwards keys to the model while a prompt has the keyboard. The prompt itself lives in the
/// model, which draws it and applies what the adapter returns; this only gives it a place in the
/// focus order.
pub(crate) struct PromptKeys;

impl Component for PromptKeys {
    fn view(&mut self, _frame: &mut Frame, _area: Rect) {}

    fn query<'a>(&'a self, _attr: Attribute) -> Option<tuirealm::props::QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> tuirealm::state::State {
        tuirealm::state::State::None
    }

    fn perform(&mut self, cmd: tuirealm::command::Cmd) -> tuirealm::command::CmdResult {
        tuirealm::command::CmdResult::Invalid(cmd)
    }
}

impl AppComponent<crate::ui::realm::types::UiMsg, AgentEvent> for PromptKeys {
    fn on(&mut self, event: &Event<AgentEvent>) -> Option<crate::ui::realm::types::UiMsg> {
        event
            .as_keyboard()
            .map(|key| crate::ui::realm::types::UiMsg::PromptKey(*key))
    }
}

/// What an adapter hands the model after a key press.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PromptEvent {
    Msg(crate::ui::realm::types::UiMsg),
    /// A printable key the prompt does not bind; the model types it into the composer.
    TypeThrough(char),
}

/// What the user has entered on one tab.
#[derive(Debug, Default, Clone)]
struct Draft {
    highlight: usize,
    note: String,
}

pub(crate) struct PromptPanel<K> {
    theme: UiTheme,
    body_list: ScrollList,
    option_list: ScrollList,
    chip: String,
    tabs: Vec<PromptTab<K>>,
    selected: Option<K>,
    drafts: HashMap<K, Draft>,
    editor: Composer,
    editing: bool,
    /// Whether the prompt has the keyboard. Unfocused, it says how to take it.
    focused: bool,
    /// Whether Enter and digits act. A panel is disarmed whenever the selected tab changes and
    /// armed again once that tab has been drawn, so a key meant for the previous tab cannot
    /// land on one the user has not seen.
    armed: bool,
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    pub(crate) fn new(theme: UiTheme) -> Self {
        Self {
            body_list: ScrollList::default(),
            option_list: ScrollList::default(),
            theme: theme.clone(),
            chip: String::new(),
            tabs: Vec::new(),
            selected: None,
            drafts: HashMap::new(),
            editor: Composer::note_editor(theme),
            editing: false,
            focused: true,
            armed: false,
        }
    }

    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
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

    /// Marks the selected tab as drawn, so Enter and digits act on it.
    pub(crate) fn arm(&mut self) {
        self.armed = true;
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
            self.armed = false;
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
            .map(|draft| draft.note.clone())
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
        self.armed = false;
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
    }

    fn digit(&mut self, digit: usize) -> Option<PanelOutcome<K>> {
        let count = self.selected_tab()?.options.len();
        if self.armed && (1..=count).contains(&digit) {
            self.draft_mut()?.highlight = digit - 1;
            self.option_list.invalidate();
            self.option_list.follow_selection();
        }
        None
    }

    fn commit(&mut self) -> Option<PanelOutcome<K>> {
        let tab = self.selected_tab()?;
        if !self.armed || !tab.state.accepts_commit() || tab.options.is_empty() {
            return None;
        }
        let key = tab.key;
        let draft = self.draft_mut()?.clone();
        // The tab is still `Open` in this panel until the adapter marks it sent, so the next
        // open tab is the first one after it.
        let next = self.selected_index().and_then(|at| {
            self.tabs
                .iter()
                .enumerate()
                .skip(at + 1)
                .find(|(_, tab)| tab.state == TabState::Open)
                .map(|(index, _)| index)
        });
        self.armed = false;
        if let Some(next) = next {
            self.select_tab(next);
        }
        Some(PanelOutcome::Commit {
            key,
            option: draft.highlight,
            note: draft.note,
        })
    }

    fn edit_note(&mut self, key: &KeyEvent) {
        self.editor.on(&Event::<AgentEvent>::Keyboard(*key));
        let note = Composer::text_from_state(self.editor.state()).unwrap_or_default();
        if let Some(draft) = self.draft_mut()
            && draft.note != note
        {
            draft.note = note;
            self.option_list.invalidate();
        }
    }

    /// Applies one key press. Enter and digits act only while armed and with no modifiers.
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
            Key::Tab if plain && self.selected.is_some() => {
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
                self.body_list.scroll_by(-3);
                None
            }
            Key::Down if ctrl => {
                self.body_list.scroll_by(3);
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
            Key::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !ch.is_control() =>
            {
                self.armed = false;
                Some(PanelOutcome::TypeThrough(ch))
            }
            _ => None,
        }
    }
}

impl<K: Copy + Eq + Hash> PromptPanel<K> {
    fn tab_strip(&self, width: u16) -> Line<'static> {
        let width = usize::from(width);
        let selected = self.selected_index().unwrap_or(0);
        let cells: Vec<(String, bool)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let marker = match tab.state {
                    TabState::Open => "○",
                    TabState::Sent => "…",
                    TabState::Answered => "✓",
                    TabState::Rejected(_) => "!",
                };
                (
                    sanitize_terminal_text(&format!("{marker} {}", tab.label)),
                    index == selected,
                )
            })
            .collect();
        // Drop leading tabs until the selected one fits, so it is never scrolled off.
        let cell_width = |text: &String| unicode_width::UnicodeWidthStr::width(text.as_str()) + 2;
        let mut start = 0;
        while start < selected
            && cells[start..=selected]
                .iter()
                .map(|(text, _)| cell_width(text))
                .sum::<usize>()
                > width
        {
            start += 1;
        }
        let spans = cells[start..].iter().flat_map(|(text, is_selected)| {
            let style = if *is_selected {
                self.theme.accent_bold
            } else {
                self.theme.secondary
            };
            [Span::styled(text.clone(), style), Span::raw("  ")]
        });
        Line::from(spans.collect::<Vec<_>>())
    }

    fn body_lines(&self, width: u16) -> (Vec<Line<'static>>, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0);
        };
        let mut lines = Vec::new();
        match &tab.state {
            TabState::Open => {}
            TabState::Sent => lines.extend(wrapped_lines(
                "Sent; waiting for the agent.",
                width,
                self.theme.secondary,
            )),
            TabState::Answered => {
                lines.extend(wrapped_lines("Answered.", width, self.theme.secondary));
            }
            TabState::Rejected(reason) => {
                lines.extend(wrapped_lines(reason, width, self.theme.secondary));
            }
        }
        lines.extend(wrapped_lines(&tab.body, width, self.theme.primary_bold));
        (lines, 0)
    }

    fn option_lines(&self, width: u16) -> (Vec<Line<'static>>, usize) {
        let Some(tab) = self.selected_tab() else {
            return (Vec::new(), 0);
        };
        let draft = self.selected.and_then(|key| self.drafts.get(&key));
        let highlight = draft.map_or(0, |draft| draft.highlight);
        let mut lines = Vec::new();
        let mut selected_row = 0;
        for (index, option) in tab.options.iter().enumerate() {
            let selected = index == highlight;
            if selected {
                selected_row = lines.len();
            }
            let style = if selected {
                self.theme.accent_bold
            } else {
                self.theme.primary_bold
            };
            let marker = if selected { ">" } else { " " };
            lines.extend(wrapped_lines(
                &format!("{marker} {}. {}", index + 1, option.label),
                width,
                style,
            ));
            if let Some(description) = &option.description {
                lines.extend(wrapped_lines(&format!("    {description}"), width, style));
            }
            if selected
                && !self.editing
                && let Some(note) = draft
                    .map(|draft| draft.note.as_str())
                    .filter(|n| !n.is_empty())
            {
                lines.extend(wrapped_lines(&format!("    note: {note}"), width, style));
            }
        }
        (lines, selected_row)
    }

    /// Rows the panel needs at `width` to show its tab strip, the whole body, every option, the
    /// note editor if open, and the footer. The caller caps it to the room it has.
    pub(crate) fn desired_height(&self, width: u16) -> u16 {
        let inner = width.saturating_sub(2).max(1);
        let rows =
            |lines: (Vec<Line<'static>>, usize)| u16::try_from(lines.0.len()).unwrap_or(u16::MAX);
        let strip = u16::from(self.tabs.len() > 1);
        let editor = if self.editing { 3 } else { 0 };
        2u16.saturating_add(strip)
            .saturating_add(rows(self.body_lines(inner)))
            .saturating_add(rows(self.option_lines(inner)))
            .saturating_add(editor)
            .saturating_add(2)
    }

    /// Draws the panel in `area`, then arms it: the selected tab has been shown, so Enter and
    /// digits may act on it.
    pub(crate) fn view(&mut self, frame: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.theme.accent_bold)
            .title(sanitize_terminal_text(&format!(" {} ", self.chip)));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.is_empty() {
            return;
        }

        let strip_height = u16::from(self.tabs.len() > 1);
        let footer_height = inner.height.saturating_sub(strip_height).min(2);
        let editor_height = if self.editing {
            inner
                .height
                .saturating_sub(strip_height + footer_height)
                .min(3)
        } else {
            0
        };
        let content_height = inner.height - strip_height - footer_height - editor_height;
        // The lists are taken out of `self` while they rebuild, since building reads the rest.
        let mut option_list = std::mem::take(&mut self.option_list);
        let option_total = option_list.fit(inner.width, |width| self.option_lines(width));
        self.option_list = option_list;
        let option_height = u16::try_from(option_total)
            .unwrap_or(u16::MAX)
            .min(content_height.saturating_sub(1));
        let body_height = content_height - option_height;
        let mut body_list = std::mem::take(&mut self.body_list);
        body_list.fit(inner.width, |width| self.body_lines(width));
        self.body_list = body_list;

        let mut y = inner.y;
        if strip_height > 0 {
            frame.render_widget(
                Paragraph::new(self.tab_strip(inner.width)),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
        self.body_list
            .render(frame, Rect::new(inner.x, y, inner.width, body_height));
        y += body_height;
        self.option_list
            .render(frame, Rect::new(inner.x, y, inner.width, option_height));
        y += option_height;
        if editor_height > 0 {
            self.editor
                .view(frame, Rect::new(inner.x, y, inner.width, editor_height));
            y += editor_height;
        }
        if footer_height > 0 {
            let footer = if self.focused {
                "Enter: confirm • 1-9: choose • ↑/↓: option • Tab: note • Esc: cancel\n←/→: tab • Home/End, Ctrl-↑/↓: scroll"
            } else {
                "Ctrl-O: answer this prompt\nThe composer keeps your draft until then."
            };
            frame.render_widget(
                Paragraph::new(footer).style(self.theme.secondary),
                Rect::new(inner.x, y, inner.width, footer_height),
            );
        }
        self.armed = self.selected.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::default_theme;
    use tuirealm::event::{Key, KeyEvent, KeyModifiers};

    fn tab(key: &'static str, state: TabState) -> PromptTab<&'static str> {
        PromptTab {
            key,
            label: key.to_owned(),
            body: format!("body of {key}"),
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
        let mut panel = PromptPanel::new(default_theme());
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
        assert_eq!(tap(&mut panel, Key::Char('2')), None);
        assert_eq!(tap(&mut panel, Key::Enter), commit("b", 1));
    }

    #[test]
    fn a_new_panel_is_disarmed_until_it_is_drawn() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", open(&["a"]));
        assert_eq!(tap(&mut panel, Key::Enter), None);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn digits_select_without_committing() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Char('3')), None);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 2));
    }

    #[test]
    fn a_digit_past_the_last_option_changes_nothing() {
        let mut panel = armed(&["a"]);
        assert_eq!(tap(&mut panel, Key::Char('2')), None);
        assert_eq!(tap(&mut panel, Key::Char('9')), None);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 1));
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
    fn an_unbound_printable_key_types_through_and_disarms() {
        let mut panel = armed(&["a"]);
        assert_eq!(
            tap(&mut panel, Key::Char('j')),
            Some(PanelOutcome::TypeThrough('j'))
        );
        assert_eq!(
            press(&mut panel, Key::Char('A'), KeyModifiers::SHIFT),
            Some(PanelOutcome::TypeThrough('A'))
        );
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn control_chords_do_not_type_through() {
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
        let mut panel = PromptPanel::new(default_theme());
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
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", vec![tab("a", TabState::Sent)]);
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), None);

        // An answered tab can be answered again, and so can one the agent refused.
        for state in [TabState::Answered, TabState::Rejected("no".into())] {
            let mut panel = PromptPanel::new(default_theme());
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
        tap(&mut panel, Key::Char('3'));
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
    fn each_tab_keeps_its_own_highlight_and_note() {
        let mut panel = armed(&["a", "b"]);
        tap(&mut panel, Key::Char('2'));
        tap(&mut panel, Key::Right);
        panel.arm();
        tap(&mut panel, Key::Char('3'));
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
        let mut panel = PromptPanel::<&'static str>::new(default_theme());
        panel.set_tabs("chip", Vec::new());
        panel.arm();
        assert_eq!(tap(&mut panel, Key::Enter), None);
        assert_eq!(tap(&mut panel, Key::Char('1')), None);
        assert_eq!(tap(&mut panel, Key::Esc), Some(PanelOutcome::Interrupt));
    }

    fn screen(panel: &mut PromptPanel<&'static str>, width: u16, height: u16) -> Vec<String> {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
        terminal
            .draw(|frame| panel.view(frame, frame.area()))
            .expect("TestBackend never fails");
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

    fn shows(screen: &[String], text: &str) -> bool {
        screen.iter().any(|row| row.contains(text))
    }

    fn long_body(key: &'static str, lines: usize) -> PromptTab<&'static str> {
        let mut tab = tab(key, TabState::Open);
        tab.body = (0..lines)
            .map(|line| format!("command line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        tab
    }

    #[test]
    fn the_footer_and_the_options_stay_visible_at_80_by_24() {
        let mut panel = PromptPanel::new(default_theme());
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
            "Enter",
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
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", vec![tab]);
        panel.arm();

        assert!(shows(&screen(&mut panel, 40, 14), "1. choice 1"));
        for _ in 0..7 {
            tap(&mut panel, Key::Down);
        }
        let scrolled = screen(&mut panel, 40, 14);
        assert!(shows(&scrolled, "8. choice 8"), "{scrolled:#?}");
        assert!(!shows(&scrolled, "1. choice 1"));
        assert!(shows(&scrolled, "Enter"));
    }

    #[test]
    fn the_tab_strip_marks_answered_and_unanswered_tabs() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs(
            "chip",
            vec![
                tab("first", TabState::Answered),
                tab("second", TabState::Open),
                tab("third", TabState::Sent),
            ],
        );
        let screen = screen(&mut panel, 80, 24);
        assert!(shows(&screen, "✓ first"), "{screen:#?}");
        assert!(shows(&screen, "○ second"));
        assert!(shows(&screen, "… third"));
    }

    #[test]
    fn a_single_tab_has_no_tab_strip() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", open(&["only"]));
        assert!(!shows(&screen(&mut panel, 80, 24), "○ only"));
    }

    #[test]
    fn a_rejected_tab_shows_why() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs(
            "chip",
            vec![tab("a", TabState::Rejected("could not save".into()))],
        );
        assert!(shows(&screen(&mut panel, 80, 24), "could not save"));
    }

    #[test]
    fn terminal_control_text_is_not_drawn() {
        let mut tab = tab("a", TabState::Open);
        tab.body = "ls \u{1b}[31mred".into();
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", vec![tab]);
        let screen = screen(&mut panel, 80, 24);
        assert!(screen.iter().all(|row| !row.contains('\u{1b}')));
    }

    #[test]
    fn view_arms_the_panel_so_the_next_enter_commits() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", open(&["a"]));
        assert_eq!(tap(&mut panel, Key::Enter), None);

        screen(&mut panel, 80, 24);
        assert_eq!(tap(&mut panel, Key::Enter), commit("a", 0));
    }

    #[test]
    fn a_panel_with_no_room_does_not_arm() {
        let mut panel = PromptPanel::new(default_theme());
        panel.set_tabs("chip", open(&["a"]));
        screen(&mut panel, 80, 2);
        assert_eq!(tap(&mut panel, Key::Enter), None);
    }

    #[test]
    fn the_body_scrolls_with_home_end_and_ctrl_arrows() {
        let mut panel = PromptPanel::new(default_theme());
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
        assert!(shows(&scrolled, "command line 3"));
    }
}
