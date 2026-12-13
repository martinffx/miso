//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Runtime act on (the frame's phase, the Git Snapshot, the Exit
//! Confirmation, whether to quit, the active theme), each written by the event that changes it.

use crate::agent::protocol::ProviderStatus;
use crate::config::SpinnerVerbs;
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::theme::{self, UiTheme};
use crate::ui::views::agent_header::TickReprojectionMemo;
use crate::ui::views::footer::{ExitConfirmation, GitSnapshot};
use crate::ui::views::{StreamSection, Verbosity};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod picker;
mod stream_section;

pub use picker::PickerKind;
pub(crate) use picker::{
    PickerKey, PickerRequest, PickerRequests, modal_picker_open, picker_keys, picker_open,
    picker_opens, picker_providers,
};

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

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub(crate) struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo, scrolled, instead of the compact few. The root layout
    /// needs it to size the Checklist, so it lives here; the scroll is the Checklist's own.
    pub checklist_expanded: bool,
    /// Whether ItemCards and Delegated Results show their bodies; Quiet until toggled.
    pub verbosity: Verbosity,
    /// The animation phase of the current frame, written once at the start of each frame; 0
    /// before the first.
    pub phase: usize,
    /// The wall-clock time of the current frame, written with `phase`; the Unix epoch before the
    /// first. The Activity Row measures elapsed time against it.
    pub now: DateTime<Utc>,
    /// What the Activity Row says for a working turn, from the startup config.
    pub spinner_verbs: SpinnerVerbs,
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
    pub config: Option<Vec<ProviderStatus>>,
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
            verbosity: Verbosity::default(),
            phase: 0,
            now: DateTime::UNIX_EPOCH,
            // Only config defaults to verbs on, so a UI that was told nothing says `working...`.
            spinner_verbs: SpinnerVerbs::Off,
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
    /// Ctrl-O: Verbose Mode on if it was off, off if it was on.
    ToggleVerbosity,
    /// The Checklist goes back to compact (a new Session, no todos, or a permission prompt).
    CollapseChecklist,
    /// A frame began in this animation phase, at this wall-clock time.
    Phase { phase: usize, now: DateTime<Utc> },
    /// The startup config says what the Activity Row shows for a working turn.
    SpinnerVerbs(SpinnerVerbs),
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
    OpenConfig(Vec<ProviderStatus>),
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
        UiAction::ToggleVerbosity => UiState {
            verbosity: match state.verbosity {
                Verbosity::Quiet => Verbosity::Verbose,
                Verbosity::Verbose => Verbosity::Quiet,
            },
            ..state
        },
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
        UiAction::Phase { phase, now } => UiState {
            phase,
            now,
            ..state
        },
        UiAction::SpinnerVerbs(spinner_verbs) => UiState {
            spinner_verbs,
            ..state
        },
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

/// Selector: whether ItemCards and Delegated Results show their bodies.
pub(crate) fn verbosity(state: &UiState) -> Verbosity {
    state.verbosity
}

/// Selector: the active theme, name and colours.
pub(crate) fn active_theme(state: &UiState) -> ActiveTheme {
    state.theme.clone()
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
pub(crate) fn config_opening(state: &UiState) -> (u64, Option<Vec<ProviderStatus>>) {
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

/// The reducer state, and the Stream Section beside it: it renders at the state's
/// width, theme and phase, and tracks what is in scrollback.
#[derive(Default)]
pub struct UiStore {
    state: UiState,
    stream_section: StreamSection,
    /// Whether the root Session has a running reasoning item, so the Stream Section reads the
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
}

#[cfg(test)]
mod tests;
