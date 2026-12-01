//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Runtime act on (the frame's phase, the Git Snapshot, the Exit
//! Confirmation, whether to quit, the active theme), each written by the event that changes it.

use crate::agent::protocol::{ProviderEntry, UiPicker};
use crate::agent::types::Session;
use crate::ui::realm::slash::PickerKind;
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::theme::{self, UiTheme};
use crate::ui::views::agent_header::{SessionTurns, TickReprojectionMemo};
use crate::ui::views::footer::{ExitConfirmation, GitSnapshot};
use crate::ui::views::projection::render_session_lines_with_style_and_tick;
use crate::ui::views::{StreamProps, StreamSection, SyncInputs};
use ratatui::text::Line;
use std::io;
use std::sync::Arc;
use std::time::Instant;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use uuid::Uuid;

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// The active theme: its canonical name and the resolved colours, shared by every themed
/// Component.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ActiveTheme {
    pub name: &'static str,
    pub theme: UiTheme,
}

impl ActiveTheme {
    /// The theme `name` resolves to, under its canonical name.
    pub(crate) fn named(name: &str) -> Self {
        Self {
            name: theme::canonical_name(name),
            theme: theme::resolve(name),
        }
    }
}

impl Default for ActiveTheme {
    fn default() -> Self {
        Self::named("default")
    }
}

/// What was asked of the Checklist's scroll, as counts the Checklist compares with the ones it
/// last applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChecklistScroll {
    /// How many times it was sent back to the top (toggled or collapsed).
    pub tops: u64,
    /// Pages down less pages up since the last top.
    pub pages: i64,
}

impl ChecklistScroll {
    fn to_top(self) -> Self {
        Self {
            tops: self.tops + 1,
            pages: 0,
        }
    }
}

/// A key the Composer forwards to the picker open beside it; the Composer keeps the rest of the
/// keys for editing the draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerKey {
    Next,
    Previous,
    Select,
    Close,
}

impl PickerKey {
    /// The picker key a key stands for: Ctrl-C and Esc close, an unmodified Enter selects, Up and
    /// Ctrl-P go to the previous row, Down and Ctrl-N to the next; `None` for any other key.
    pub(crate) fn from_key(key: &KeyEvent) -> Option<Self> {
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_modified = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            Key::Char('c' | 'C') if is_ctrl => Some(Self::Close),
            Key::Enter if !is_modified => Some(Self::Select),
            Key::Esc => Some(Self::Close),
            Key::Up => Some(Self::Previous),
            Key::Char('p' | 'P') if is_ctrl => Some(Self::Previous),
            Key::Down => Some(Self::Next),
            Key::Char('n' | 'N') if is_ctrl => Some(Self::Next),
            _ => None,
        }
    }
}

/// A picker asked for. The Providers picker carries the Agent's providers it lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PickerRequest {
    Commands,
    Files,
    Help,
    Agents,
    Models,
    Modes,
    Themes,
    Providers(Arc<Vec<ProviderEntry>>),
}

impl PickerRequest {
    pub(crate) fn kind(&self) -> PickerKind {
        match self {
            Self::Commands => PickerKind::Commands,
            Self::Files => PickerKind::Files,
            Self::Help => PickerKind::Help,
            Self::Agents => PickerKind::Agents,
            Self::Models => PickerKind::Models,
            Self::Modes => PickerKind::Modes,
            Self::Themes => PickerKind::Themes,
            Self::Providers(_) => PickerKind::Providers,
        }
    }
}

impl From<UiPicker> for PickerRequest {
    fn from(picker: UiPicker) -> Self {
        match picker {
            UiPicker::Commands => Self::Commands,
            UiPicker::Help => Self::Help,
            UiPicker::Models => Self::Models,
            UiPicker::Providers(entries) => Self::Providers(Arc::new(entries)),
            UiPicker::Themes => Self::Themes,
            UiPicker::Modes => Self::Modes,
            UiPicker::Agents => Self::Agents,
        }
    }
}

/// A request for `kind` in a test; the Providers kind has no list to ask with.
#[cfg(test)]
impl TryFrom<PickerKind> for PickerRequest {
    type Error = PickerKind;

    fn try_from(kind: PickerKind) -> Result<Self, PickerKind> {
        match kind {
            PickerKind::Commands => Ok(Self::Commands),
            PickerKind::Files => Ok(Self::Files),
            PickerKind::Help => Ok(Self::Help),
            PickerKind::Agents => Ok(Self::Agents),
            PickerKind::Models => Ok(Self::Models),
            PickerKind::Modes => Ok(Self::Modes),
            PickerKind::Themes => Ok(Self::Themes),
            PickerKind::Providers => Err(kind),
        }
    }
}

/// What was asked of the pickers: the latest open request and the keys forwarded since the Picker
/// last looked. The Picker compares `opens` with the count it last acted on, and drains `keys`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PickerRequests {
    /// The picker asked for and not yet closed.
    pub open: Option<PickerRequest>,
    /// How many times a picker was asked for; a request for the picker already open restarts it.
    pub opens: u64,
    /// Forwarded keys not yet handled, oldest first.
    pub keys: Vec<PickerKey>,
}

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub(crate) struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo, scrolled, instead of the compact few. The root layout
    /// needs it to size the Checklist, so it lives here; the scroll is the Checklist's own.
    pub checklist_expanded: bool,
    /// The animation phase of the current frame, written once at the start of each frame; 0
    /// before the first.
    pub phase: usize,
    /// The latest Git Snapshot, once a probe has returned one.
    pub git: Option<GitSnapshot>,
    /// Whether the Exit Confirmation window is open.
    pub exit: ExitConfirmation,
    /// The run loop ends: something asked Miso to quit.
    pub quit: bool,
    /// The history-dependent state of the turn summary.
    pub turn: TurnState,
    /// The active theme, written by `/theme`, the Themes picker and `/config`.
    pub theme: ActiveTheme,
    /// Running children the user hid from the agent blocks.
    pub hidden_children: imbl::HashSet<Uuid>,
    /// The child the inspector is showing, if it is open.
    pub inspected: Option<Uuid>,
    /// What was asked of the Checklist's scroll; the Checklist answers the difference from what it
    /// last applied.
    pub checklist_scroll: ChecklistScroll,
    /// The Config Prompt is open and lists these providers.
    pub config: Option<Vec<ProviderEntry>>,
    /// How many times the Config Prompt was opened from closed: the prompt resets its drafts
    /// when this moves.
    pub config_opens: u64,
    /// The `/permissions` panel is open.
    pub permissions_open: bool,
    /// How many times the panel was opened from closed.
    pub permissions_opens: u64,
    /// What was asked of the pickers.
    pub picker: PickerRequests,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
            phase: 0,
            git: None,
            exit: ExitConfirmation::Disarmed,
            quit: false,
            turn: TurnState::default(),
            theme: ActiveTheme::default(),
            hidden_children: imbl::HashSet::new(),
            inspected: None,
            checklist_scroll: ChecklistScroll::default(),
            config: None,
            config_opens: 0,
            permissions_open: false,
            permissions_opens: 0,
            picker: PickerRequests::default(),
        }
    }
}

/// Everything that changes the UI Store.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    /// The terminal was read and has this `(width, height)`.
    Resized(u16, u16),
    /// Ctrl-T: expand a compact Checklist or collapse an expanded one.
    ToggleChecklist,
    /// The Checklist goes back to compact (a new Session, no todos, or a permission prompt).
    CollapseChecklist,
    /// A frame began in this animation phase.
    Phase(usize),
    /// A probe returned this Git Snapshot.
    Git(GitSnapshot),
    /// The Exit Confirmation window opened at `at`, on this draft.
    ArmExit { at: Instant, draft: Arc<str> },
    /// The Exit Confirmation window closed.
    DisarmExit,
    /// Miso is to quit, or not.
    Quit(bool),
    /// The turn summary's history changed.
    Turn(TurnAction),
    /// This theme is now active.
    Theme(Box<ActiveTheme>),
    /// Child `id` is hidden from the agent blocks if it was shown, shown if it was hidden.
    ToggleChildHidden(Uuid),
    /// The inspector shows this child, or is closed.
    Inspect(Option<Uuid>),
    /// A new Session has no children to hide and none to inspect.
    ForgetChildren,
    /// PgUp or PgDn: the Checklist moves a page. Ignored unless it is expanded.
    PageChecklist { down: bool },
    /// `/config`: the Config Prompt opens listing these providers, or refreshes them if open.
    OpenConfig(Vec<ProviderEntry>),
    /// The Config Prompt closed.
    CloseConfig,
    /// `/permissions`: the panel opens.
    OpenPermissions,
    /// The panel closed.
    ClosePermissions,
    /// A picker is asked for.
    OpenPicker(PickerRequest),
    /// The picker is closed, or no picker is wanted.
    ClosePicker,
    /// The Composer forwards a key to the open picker; ignored when none is open.
    PickerKey(PickerKey),
    /// The Picker handled this many of the oldest forwarded keys.
    PickerKeysHandled(usize),
}

/// The pure reducer: `fn(state, action) -> state`.
pub(crate) fn reduce(state: UiState, action: UiAction) -> UiState {
    match action {
        UiAction::Resized(width, height) => UiState {
            size: (width, height),
            ..state
        },
        UiAction::ToggleChecklist => {
            let mut state = state;
            state.checklist_expanded = !state.checklist_expanded;
            state.checklist_scroll = state.checklist_scroll.to_top();
            state
        }
        UiAction::CollapseChecklist => {
            let mut state = state;
            state.checklist_expanded = false;
            state.checklist_scroll = state.checklist_scroll.to_top();
            state
        }
        UiAction::PageChecklist { down } => {
            let mut state = state;
            if state.checklist_expanded {
                state.checklist_scroll.pages += if down { 1 } else { -1 };
            }
            state
        }
        UiAction::OpenConfig(providers) => UiState {
            config_opens: state.config_opens + u64::from(state.config.is_none()),
            config: Some(providers),
            ..state
        },
        UiAction::CloseConfig => UiState {
            config: None,
            ..state
        },
        UiAction::OpenPermissions => UiState {
            permissions_opens: state.permissions_opens + u64::from(!state.permissions_open),
            permissions_open: true,
            ..state
        },
        UiAction::ClosePermissions => UiState {
            permissions_open: false,
            ..state
        },
        UiAction::OpenPicker(request) => UiState {
            picker: PickerRequests {
                open: Some(request),
                opens: state.picker.opens + 1,
                keys: Vec::new(),
            },
            ..state
        },
        UiAction::ClosePicker => UiState {
            picker: PickerRequests {
                open: None,
                keys: Vec::new(),
                ..state.picker
            },
            ..state
        },
        UiAction::PickerKey(key) => {
            let mut state = state;
            if state.picker.open.is_some() {
                state.picker.keys.push(key);
            }
            state
        }
        UiAction::PickerKeysHandled(count) => {
            let mut state = state;
            let count = count.min(state.picker.keys.len());
            state.picker.keys.drain(..count);
            state
        }
        UiAction::Phase(phase) => UiState { phase, ..state },
        UiAction::Git(snapshot) => UiState {
            git: Some(snapshot),
            ..state
        },
        UiAction::Quit(quit) => UiState { quit, ..state },
        UiAction::ArmExit { at, draft } => UiState {
            exit: {
                let mut exit = ExitConfirmation::Disarmed;
                exit.arm(at, draft);
                exit
            },
            ..state
        },
        UiAction::DisarmExit => UiState {
            exit: ExitConfirmation::Disarmed,
            ..state
        },
        UiAction::Turn(action) => UiState {
            turn: state.turn.reduce(action),
            ..state
        },
        UiAction::Theme(theme) => UiState {
            theme: *theme,
            ..state
        },
        UiAction::ToggleChildHidden(id) => {
            let mut state = state;
            if state.hidden_children.remove(&id).is_none() {
                state.hidden_children.insert(id);
            }
            state
        }
        UiAction::Inspect(inspected) => UiState { inspected, ..state },
        UiAction::ForgetChildren => UiState {
            hidden_children: imbl::HashSet::new(),
            inspected: None,
            ..state
        },
    }
}

/// Selector: the terminal's `(width, height)`.
pub(crate) fn terminal_size(state: &UiState) -> (u16, u16) {
    state.size
}

/// Selector: the animation phase of the current frame.
pub(crate) fn phase(state: &UiState) -> usize {
    state.phase
}

/// Selector: whether Miso is to quit.
pub(crate) fn quit(state: &UiState) -> bool {
    state.quit
}

/// Selector: whether the Checklist is expanded.
pub(crate) fn checklist_expanded(state: &UiState) -> bool {
    state.checklist_expanded
}

/// Selector: the resolved theme.
pub(crate) fn theme(state: &UiState) -> UiTheme {
    state.theme.theme.clone()
}

/// Selector: the Exit Confirmation is open at `now` and `draft` is the draft it was armed on, so
/// any edit of the draft cancels it.
pub(crate) fn exit_armed(state: &UiState, now: Instant, draft: &Arc<str>) -> bool {
    state.exit.is_armed_on(now, draft)
}

/// Selector: the running children the user hid.
pub(crate) fn hidden_children(state: &UiState) -> imbl::HashSet<Uuid> {
    state.hidden_children.clone()
}

/// Selector: the child the inspector is showing, if it is open.
pub(crate) fn inspected(state: &UiState) -> Option<Uuid> {
    state.inspected
}

/// Selector: what was asked of the Checklist's scroll.
pub(crate) fn checklist_scroll(state: &UiState) -> ChecklistScroll {
    state.checklist_scroll
}

/// Selector: how many times the Config Prompt was opened, and the providers it lists while open.
pub(crate) fn config_opening(state: &UiState) -> (u64, Option<Vec<ProviderEntry>>) {
    (state.config_opens, state.config.clone())
}

/// Selector: whether the Config Prompt is open.
pub(crate) fn config_open(state: &UiState) -> bool {
    state.config.is_some()
}

/// Selector: whether the `/permissions` panel is open.
pub(crate) fn permissions_open(state: &UiState) -> bool {
    state.permissions_open
}

/// Selector: how many times the panel was opened from closed.
pub(crate) fn permissions_opens(state: &UiState) -> u64 {
    state.permissions_opens
}

/// Selector: the kind of the picker asked for and not yet closed.
pub(crate) fn picker_open(state: &UiState) -> Option<PickerKind> {
    state.picker.open.as_ref().map(PickerRequest::kind)
}

/// Selector: whether a Modal picker is asked for and not yet closed. A Modal takes the keys from
/// the Composer and hides it.
pub(crate) fn modal_picker_open(state: &UiState) -> bool {
    state
        .picker
        .open
        .as_ref()
        .is_some_and(|request| request.kind().is_modal())
}

/// Selector: how many times a picker was asked for.
pub(crate) fn picker_opens(state: &UiState) -> u64 {
    state.picker.opens
}

/// Selector: the keys forwarded to the open Composer Picker and not yet handled, oldest first.
pub(crate) fn picker_keys(state: &UiState) -> Vec<PickerKey> {
    state.picker.keys.clone()
}

/// Selector: the providers the Providers picker lists.
pub(crate) fn picker_providers(state: &UiState) -> Option<Arc<Vec<ProviderEntry>>> {
    match &state.picker.open {
        Some(PickerRequest::Providers(entries)) => Some(entries.clone()),
        _ => None,
    }
}

/// The reducer state, and the transcript beside it: the Stream Section renders at the state's
/// width, theme and phase, and tracks what is in scrollback.
#[derive(Default)]
pub struct UiStore {
    state: UiState,
    transcript: StreamSection,
    /// Whether the root Session has a running reasoning item, so the transcript reads the
    /// animation phase; scanned once per root turns vector, not once per frame.
    root_needs_tick: TickReprojectionMemo,
}

impl std::fmt::Debug for UiStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiStore")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl UiStore {
    pub(crate) fn select<T>(&self, selector: impl FnOnce(&UiState) -> T) -> T {
        selector(&self.state)
    }

    pub(crate) fn dispatch(&mut self, action: UiAction) {
        self.state = reduce(std::mem::take(&mut self.state), action);
    }

    /// Plans the transcript for `session` at the current width, theme and phase, and hands each
    /// newly stable line to `insert` exactly once. Idempotent: repeating it with the same inputs
    /// replans nothing. A failed `insert` leaves the lines live, and the next call retries.
    pub(crate) fn commit(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let thinking_tick = if *self.root_needs_tick.get(
            SessionTurns::of(session),
            SessionTurns::need_tick_reprojection,
        ) {
            self.state.phase
        } else {
            0
        };
        self.transcript.sync(
            &SyncInputs {
                session,
                theme: &self.state.theme.theme,
                width: self.state.size.0,
                thinking_tick,
            },
            insert,
        );
    }

    /// Commits every stable line of `session` not yet in scrollback, rendered as the live frame
    /// is, for the final flush before exit.
    pub(crate) fn flush_stable(
        &mut self,
        session: &Session,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let rendered = render_session_lines_with_style_and_tick(
            session,
            &self.state.theme.theme,
            self.state.size.0,
            self.state.phase,
        );
        self.transcript
            .flush_stable(session.id(), &rendered, insert);
    }

    /// Selector: what the Stream Component cuts its tail from.
    pub(crate) fn live_tail(&self) -> StreamProps {
        self.transcript.props(&self.state.theme.theme)
    }

    /// Selector: the lines not yet committed, which the layout reserves room for.
    pub(crate) fn live_line_count(&self) -> usize {
        self.transcript.live_line_count()
    }

    #[cfg(test)]
    pub(crate) fn transcript(&self) -> &StreamSection {
        &self.transcript
    }

    #[cfg(test)]
    pub(crate) fn transcript_mut(&mut self) -> &mut StreamSection {
        &mut self.transcript
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_the_fallback_until_resized() {
        let store = UiStore::default();
        assert_eq!(store.select(terminal_size), FALLBACK_TERMINAL_SIZE);
    }

    #[test]
    fn resized_replaces_the_size() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(120, 40));
        assert_eq!(store.select(terminal_size), (120, 40));
        store.dispatch(UiAction::Resized(30, 10));
        assert_eq!(store.select(terminal_size), (30, 10));
    }

    #[test]
    fn the_checklist_toggles_and_collapses() {
        let mut store = UiStore::default();
        assert!(!store.select(checklist_expanded));
        store.dispatch(UiAction::ToggleChecklist);
        assert!(store.select(checklist_expanded));
        store.dispatch(UiAction::Resized(10, 10));
        assert!(store.select(checklist_expanded));
        store.dispatch(UiAction::CollapseChecklist);
        assert!(!store.select(checklist_expanded));
        store.dispatch(UiAction::CollapseChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        assert!(!store.select(checklist_expanded));
    }

    #[test]
    fn phase_and_git_replace_what_was_there() {
        let mut store = UiStore::default();
        assert_eq!(store.select(phase), 0);
        store.dispatch(UiAction::Phase(3));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(phase), 3);
        store.dispatch(UiAction::Git(GitSnapshot::NoBranch));
        assert_eq!(
            store.select(|ui| ui.git.clone()),
            Some(GitSnapshot::NoBranch)
        );
    }

    #[test]
    fn exit_is_armed_until_disarmed_while_the_draft_is_the_one_it_was_armed_on() {
        let mut store = UiStore::default();
        let now = Instant::now();
        let draft: Arc<str> = Arc::from("");
        assert!(!store.select(|ui| exit_armed(ui, now, &draft)));
        store.dispatch(UiAction::ArmExit {
            at: now,
            draft: draft.clone(),
        });
        assert!(store.select(|ui| exit_armed(ui, now, &draft)));
        store.dispatch(UiAction::DisarmExit);
        assert!(!store.select(|ui| exit_armed(ui, now, &draft)));
    }

    #[test]
    fn exit_is_disarmed_after_any_draft_change() {
        let mut store = UiStore::default();
        let now = Instant::now();
        let armed_on: Arc<str> = Arc::from("");
        store.dispatch(UiAction::ArmExit {
            at: now,
            draft: armed_on.clone(),
        });

        let same_text_replaced: Arc<str> = Arc::from("");
        assert!(store.select(|ui| exit_armed(ui, now, &armed_on)));
        assert!(
            !store.select(|ui| exit_armed(ui, now, &same_text_replaced)),
            "a replaced draft is a changed draft, even with equal text"
        );
    }

    #[test]
    fn quit_is_off_until_asked_then_stays_on_until_withdrawn() {
        let mut store = UiStore::default();
        assert!(!store.select(quit));
        store.dispatch(UiAction::Resized(10, 10));
        assert!(!store.select(quit));
        store.dispatch(UiAction::Quit(true));
        store.dispatch(UiAction::Phase(1));
        assert!(store.select(quit));
        store.dispatch(UiAction::Quit(false));
        assert!(!store.select(quit));
    }

    #[test]
    fn theme_defaults_then_is_replaced() {
        let mut store = UiStore::default();
        assert_eq!(store.select(|ui| ui.theme.name), "default");
        assert_eq!(store.select(theme), theme::resolve("default"));
        store.dispatch(UiAction::Theme(Box::new(ActiveTheme::named("dracula"))));
        store.dispatch(UiAction::Resized(10, 10));
        assert_eq!(store.select(|ui| ui.theme.name), "dracula");
        assert_eq!(store.select(theme), theme::resolve("dracula"));
    }

    #[test]
    fn hiding_toggles_inspecting_replaces_and_a_new_session_forgets_both() {
        let mut store = UiStore::default();
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        store.dispatch(UiAction::ToggleChildHidden(first));
        store.dispatch(UiAction::ToggleChildHidden(second));
        store.dispatch(UiAction::ToggleChildHidden(first));
        let hidden = store.select(hidden_children);
        assert!(hidden.contains(&second) && !hidden.contains(&first));

        assert_eq!(store.select(inspected), None);
        store.dispatch(UiAction::Inspect(Some(first)));
        store.dispatch(UiAction::Inspect(Some(second)));
        assert_eq!(store.select(inspected), Some(second));

        store.dispatch(UiAction::ForgetChildren);
        assert!(store.select(hidden_children).is_empty());
        assert_eq!(store.select(inspected), None);
    }

    #[test]
    fn a_top_zeroes_the_pages_before_it_and_a_page_needs_an_expanded_checklist() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::PageChecklist { down: true });
        assert_eq!(store.select(checklist_scroll), ChecklistScroll::default());
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::PageChecklist { down: true });
        store.dispatch(UiAction::PageChecklist { down: true });
        store.dispatch(UiAction::PageChecklist { down: false });
        assert_eq!(
            store.select(checklist_scroll),
            ChecklistScroll { tops: 1, pages: 1 }
        );
        store.dispatch(UiAction::CollapseChecklist);
        store.dispatch(UiAction::ToggleChecklist);
        store.dispatch(UiAction::PageChecklist { down: true });
        assert_eq!(
            store.select(checklist_scroll),
            ChecklistScroll { tops: 3, pages: 1 }
        );
    }

    #[test]
    fn config_counts_an_opening_from_closed_and_a_reopen_while_open_only_refreshes() {
        let mut store = UiStore::default();
        assert_eq!(store.select(config_opening), (0, None));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        assert_eq!(store.select(config_opening), (1, Some(Vec::new())));
        assert!(store.select(config_open));
        store.dispatch(UiAction::CloseConfig);
        assert!(!store.select(config_open));
        store.dispatch(UiAction::OpenConfig(Vec::new()));
        assert_eq!(store.select(config_opening).0, 2);
    }

    #[test]
    fn permissions_counts_an_opening_from_closed() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::OpenPermissions);
        store.dispatch(UiAction::OpenPermissions);
        assert!(store.select(permissions_open));
        assert_eq!(store.select(permissions_opens), 1);
        store.dispatch(UiAction::ClosePermissions);
        assert!(!store.select(permissions_open));
        store.dispatch(UiAction::OpenPermissions);
        assert_eq!(store.select(permissions_opens), 2);
    }

    #[test]
    fn a_picker_request_opens_it_and_every_request_is_counted() {
        let mut store = UiStore::default();
        assert_eq!(store.select(picker_open), None);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert_eq!(store.select(picker_open), Some(PickerKind::Commands));
        assert_eq!(store.select(picker_opens), 1);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert_eq!(
            store.select(picker_opens),
            2,
            "asking again restarts the picker"
        );

        store.dispatch(UiAction::ClosePicker);
        assert_eq!(store.select(picker_open), None);
        assert_eq!(store.select(picker_opens), 2);
    }

    #[test]
    fn only_the_modal_kinds_are_modal_and_the_providers_ride_with_their_request() {
        let mut store = UiStore::default();
        assert!(!store.select(modal_picker_open));
        for (request, modal) in [
            (PickerRequest::Commands, false),
            (PickerRequest::Files, false),
            (PickerRequest::Help, true),
            (PickerRequest::Agents, true),
            (PickerRequest::Models, true),
            (PickerRequest::Modes, true),
            (PickerRequest::Themes, true),
        ] {
            store.dispatch(UiAction::OpenPicker(request.clone()));
            assert_eq!(store.select(modal_picker_open), modal, "{request:?}");
            assert_eq!(store.select(picker_providers), None);
        }

        let providers = Arc::new(Vec::new());
        store.dispatch(UiAction::OpenPicker(PickerRequest::Providers(
            providers.clone(),
        )));
        assert!(store.select(modal_picker_open));
        assert_eq!(store.select(picker_open), Some(PickerKind::Providers));
        assert_eq!(store.select(picker_providers), Some(providers));
        assert_eq!(store.select(picker_opens), 8);

        store.dispatch(UiAction::OpenPicker(PickerRequest::Models));
        assert_eq!(store.select(picker_providers), None);
        store.dispatch(UiAction::OpenPicker(PickerRequest::Providers(Arc::new(
            Vec::new(),
        ))));
        store.dispatch(UiAction::ClosePicker);
        assert_eq!(store.select(picker_providers), None);
        assert!(!store.select(modal_picker_open));
    }

    #[test]
    fn forwarded_keys_queue_in_order_until_handled_and_none_queue_without_a_picker() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::PickerKey(PickerKey::Next));
        assert!(store.select(picker_keys).is_empty());

        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        for key in [PickerKey::Next, PickerKey::Previous, PickerKey::Select] {
            store.dispatch(UiAction::PickerKey(key));
        }
        assert_eq!(
            store.select(picker_keys),
            [PickerKey::Next, PickerKey::Previous, PickerKey::Select]
        );

        store.dispatch(UiAction::PickerKeysHandled(2));
        assert_eq!(store.select(picker_keys), [PickerKey::Select]);
        store.dispatch(UiAction::PickerKeysHandled(5));
        assert!(store.select(picker_keys).is_empty());
    }

    #[test]
    fn opening_or_closing_a_picker_drops_the_keys_forwarded_to_the_last_one() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        store.dispatch(UiAction::PickerKey(PickerKey::Close));
        store.dispatch(UiAction::OpenPicker(PickerRequest::Commands));
        assert!(store.select(picker_keys).is_empty());

        store.dispatch(UiAction::PickerKey(PickerKey::Close));
        store.dispatch(UiAction::ClosePicker);
        assert!(store.select(picker_keys).is_empty());
    }

    fn user_session(text: &str) -> crate::agent::types::Session {
        use crate::agent::types::{Turn, UserTurn, UserTurnStatus};
        let mut session = crate::agent::types::Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                &[text],
                UserTurnStatus::Done,
            )));
        session
    }

    fn thinking_session() -> crate::agent::types::Session {
        use crate::agent::types::{AssistantTurn, Item, ReasoningItem, ReasoningItemStatus};
        use crate::agent::types::{Turn, TurnStatus};
        let mut session = crate::agent::types::Session::default();
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                vec![Item::Reasoning(ReasoningItem::new(
                    "checking",
                    ReasoningItemStatus::Running,
                ))],
            )));
        session
    }

    /// Commits `session`, returning the lines handed to scrollback.
    fn commit(store: &mut UiStore, session: &crate::agent::types::Session) -> Vec<String> {
        let mut inserted = Vec::new();
        store.commit(session, |lines| {
            inserted.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        inserted
    }

    #[test]
    fn commit_hands_each_stable_line_to_insert_once() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");

        let first = commit(&mut store, &session);
        assert!(first.iter().any(|line| line.contains("hello")));
        assert!(commit(&mut store, &session).is_empty(), "same inputs");
        assert_eq!(store.live_line_count(), 0, "everything stable is committed");
    }

    #[test]
    fn a_failed_insert_leaves_the_lines_live_and_is_retried() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");
        store.commit(&session, |_| Err(io::Error::other("closed")));
        assert!(store.live_line_count() > 0);
        assert!(!commit(&mut store, &session).is_empty());
        assert_eq!(store.live_line_count(), 0);
    }

    #[test]
    fn a_width_change_replans_without_committing_again() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(80, 24));
        let session = user_session("hello");
        commit(&mut store, &session);
        let before = store.live_tail().rendered;

        store.dispatch(UiAction::Resized(30, 24));
        assert!(commit(&mut store, &session).is_empty());
        assert!(!Arc::ptr_eq(&before, &store.live_tail().rendered));
    }

    #[test]
    fn the_phase_replans_only_while_something_is_thinking() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let idle = user_session("hello");
        commit(&mut store, &idle);
        let before = store.live_tail().rendered;
        store.dispatch(UiAction::Phase(1));
        commit(&mut store, &idle);
        assert!(Arc::ptr_eq(&before, &store.live_tail().rendered));

        let thinking = thinking_session();
        commit(&mut store, &thinking);
        let before = store.live_tail().rendered;
        store.dispatch(UiAction::Phase(2));
        commit(&mut store, &thinking);
        assert!(!Arc::ptr_eq(&before, &store.live_tail().rendered));
    }

    #[test]
    fn flush_stable_commits_what_the_last_frame_left_out() {
        let mut store = UiStore::default();
        store.dispatch(UiAction::Resized(40, 24));
        let session = user_session("hello");
        let mut flushed = Vec::new();
        store.flush_stable(&session, |lines| {
            flushed.extend(lines.iter().map(|line| line.to_string()));
            Ok(())
        });
        assert!(flushed.iter().any(|line| line.contains("hello")));
        assert!(commit(&mut store, &session).is_empty(), "already flushed");
    }
}
