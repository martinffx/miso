//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Runtime act on (the frame's phase, the Git Snapshot, the Exit
//! Confirmation, whether to quit, the active theme), each written by the event that changes it.

use crate::agent::protocol::ProviderStatus;
use crate::config::{DirectoryTrust, ModelNames, ProviderTable, SpinnerVerbs, TrustKey};
use crate::keymap::{Chord, KeyAction, Keymap};
use crate::ui::store::turn::{TurnAction, TurnState};
use crate::ui::theme::{self, UiTheme};
use crate::ui::views::agent_header::TickReprojectionMemo;
use crate::ui::views::footer::{ExitConfirmation, GitSnapshot};
use crate::ui::views::transcript::position::Position;
use crate::ui::views::{StreamSection, Verbosity};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod picker;
mod stream_section;
mod transcript;

pub use picker::PickerKind;
pub(crate) use picker::{
    PickerKey, PickerRequest, PickerRequests, modal_picker_open, picker_keys, picker_open,
    picker_opens, picker_providers,
};
#[cfg(test)]
pub(crate) use transcript::COPY_NOTICE_WINDOW;
pub(crate) use transcript::{
    CopyId, CopyNotice, CopyResult, TranscriptMode, TranscriptState, copy_notice, last_copy,
    transcript_held, transcript_mode, transcript_position, transcript_selected,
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

/// The chords of a Key Sequence pressed so far, which the Composer is waiting to finish. Never
/// empty: no chords pressed is no `Pending`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pending(Vec<Chord>);

impl Pending {
    pub(crate) fn chords(&self) -> &[Chord] {
        &self.0
    }
}

/// The keys the hints name, as the Keymap spells them, worked out once when the Keymap is set so
/// the selectors stay O(1); `None` is an unbound action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyHints {
    /// The key that cancels, which also confirms the exit.
    pub exit: Option<Arc<str>>,
    /// The key that cycles the mode.
    pub cycle: Option<Arc<str>>,
    /// The key that toggles the Checklist.
    pub checklist_toggle: Option<Arc<str>>,
}

impl KeyHints {
    fn of(keymap: &Keymap) -> Self {
        let key = |action| {
            keymap
                .keys_for(action)
                .map(|keys| Arc::from(keys.to_string()))
        };
        Self {
            exit: key(KeyAction::Cancel),
            cycle: key(KeyAction::CycleMode),
            checklist_toggle: key(KeyAction::ChecklistToggle),
        }
    }
}

impl Default for KeyHints {
    fn default() -> Self {
        Self::of(&Keymap::default())
    }
}

/// A tab of the Config Prompt. It lives here so that an action can name one without the store
/// importing the component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ConfigTab {
    General,
    Model,
    Permissions,
    Tools,
    Mcp,
}

/// Where the Trust Prompt stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum TrustRequest {
    #[default]
    Closed,
    /// The prompt is open.
    Asking,
    /// Open, with an answer sent from a Session with no turns, whose fresh Session waits until
    /// the published config shows it, so the new root reads the decision.
    Awaiting(TrustKey, DirectoryTrust),
}

/// How the UI uses the terminal, chosen from the Client's Config at launch; it never changes
/// mid-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayMode {
    /// Scrollback Mode: a Viewport at the bottom, with finished lines in Native Scrollback.
    #[default]
    Scrollback,
    /// Fullscreen Mode: the whole alternate screen.
    Fullscreen,
}

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub(crate) struct UiState {
    /// The launch-time display mode, set once at startup.
    pub display_mode: DisplayMode,
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo instead of the compact few. The root layout needs it to
    /// size the Checklist, so it lives here.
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
    /// The child being viewed, `None` for main.
    pub inspected: Option<Uuid>,
    /// Where the Transcript is read from.
    pub transcript: TranscriptState,
    /// The last copy to end, which the Mode Line reports for a moment.
    pub copy: Option<CopyNotice>,
    /// The Agent List has asked for the keys. The Screen gives it them only while the list shows
    /// and nothing with priority has them.
    pub list_focus: bool,
    /// The Provider Profiles the picker and `/config` list models from.
    pub provider_table: Arc<ProviderTable>,
    /// The model names of each models.dev provider, read from the cache at startup.
    pub model_names: Arc<ModelNames>,
    /// The Config Prompt is open and lists these providers.
    pub config: Option<Vec<ProviderStatus>>,
    /// How many times the Config Prompt was opened from closed or on a tab: the prompt resets its
    /// drafts and shows `config_tab` when this moves.
    pub config_opens: u64,
    /// The tab the last of those openings starts on.
    pub config_tab: ConfigTab,
    /// The `/permissions` panel is open.
    pub permissions_open: bool,
    /// How many times the panel was opened from closed.
    pub permissions_opens: u64,
    /// The Trust Prompt.
    pub trust: TrustRequest,
    /// How many times the Trust Prompt was opened from closed: the prompt resets when this moves.
    pub trust_opens: u64,
    /// The Project Servers Prompt is open.
    pub project_servers_open: bool,
    /// How many times it was opened from closed: the prompt resets when this moves.
    pub project_servers_opens: u64,
    /// What was asked of the pickers.
    pub picker: PickerRequests,
    /// The user's key bindings, set once at startup.
    pub keymap: Arc<Keymap>,
    /// The keys the hints name, from `keymap`.
    pub key_hints: KeyHints,
    /// The start of a Key Sequence the Composer is waiting to see finished.
    pub pending: Option<Pending>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            display_mode: DisplayMode::default(),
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
            inspected: None,
            transcript: TranscriptState::default(),
            copy: None,
            list_focus: false,
            provider_table: Arc::new(ProviderTable::built_in()),
            model_names: Arc::new(ModelNames::default()),
            config: None,
            config_opens: 0,
            config_tab: ConfigTab::General,
            permissions_open: false,
            permissions_opens: 0,
            trust: TrustRequest::Closed,
            trust_opens: 0,
            project_servers_open: false,
            project_servers_opens: 0,
            picker: PickerRequests::default(),
            keymap: Arc::new(Keymap::default()),
            key_hints: KeyHints::default(),
            pending: None,
        }
    }
}

/// Everything that changes the UI Store.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    /// This launch draws in this mode.
    DisplayMode(DisplayMode),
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
    /// These are the user's key bindings.
    Keymap(Arc<Keymap>),
    /// The startup Provider Table and the models.dev model names.
    ProviderModels {
        provider_table: ProviderTable,
        model_names: ModelNames,
    },
    /// The key pressed continues the pending Key Sequence, or begins one.
    KeyPending(Chord),
    /// No Key Sequence is pending.
    ClearPending,
    /// Views this child, or main for `None`. Another view opens at its latest output.
    Inspect(Option<Uuid>),
    /// The Transcript is read from here.
    ReadFrom(Position),
    /// A copy ended.
    CopyFinished(CopyNotice),
    /// Something in the Transcript is selected, and the Composer has the keys.
    SelectionStarted,
    /// The Transcript takes the keys for select mode.
    StartSelect,
    /// Nothing is selected any more and select mode is left: the Transcript drops what it held.
    ClearSelection,
    /// A message was sent to the Viewed Agent: Fullscreen Mode follows its output again.
    MessageSent,
    /// Down from an empty Composer: the Agent List asks for the keys.
    FocusList,
    /// The Agent List gives the keys back to the Composer.
    BlurList,
    /// A new Session has no child to inspect, and is read from its latest output.
    ForgetChildren,
    /// `/config`: the Config Prompt opens listing these providers, or refreshes them if open. With
    /// a tab (`/mcp`), it starts afresh on that tab, an open prompt included; without one, a prompt
    /// that opens starts on its first.
    OpenConfig(Vec<ProviderStatus>, Option<ConfigTab>),
    /// The Config Prompt closed.
    CloseConfig,
    /// `/permissions`: the panel opens.
    OpenPermissions,
    /// The panel closed.
    ClosePermissions,
    /// `/trust` or the startup question: the Trust Prompt opens.
    OpenTrust,
    /// The Trust Prompt closed.
    CloseTrust,
    /// A Trust Prompt answer was sent from a Session with no turns: a fresh Session follows once
    /// the published config shows it. Ignored while the prompt is closed.
    AwaitTrust(TrustKey, DirectoryTrust),
    /// A root's `.mcp.json` is to be asked about: the Project Servers Prompt opens.
    OpenProjectServers,
    /// The Project Servers Prompt closed.
    CloseProjectServers,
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
        UiAction::DisplayMode(display_mode) => UiState {
            display_mode,
            ..state
        },
        UiAction::Resized(width, height) => UiState {
            size: (width, height),
            ..state
        },
        UiAction::ToggleChecklist => UiState {
            checklist_expanded: !state.checklist_expanded,
            ..state
        },
        UiAction::ToggleVerbosity => UiState {
            verbosity: match state.verbosity {
                Verbosity::Quiet => Verbosity::Verbose,
                Verbosity::Verbose => Verbosity::Quiet,
            },
            ..state
        },
        UiAction::CollapseChecklist => UiState {
            checklist_expanded: false,
            ..state
        },
        UiAction::OpenConfig(providers, tab) => {
            let closed = state.config.is_none();
            let tab = tab.or(closed.then_some(ConfigTab::General));
            UiState {
                config: Some(providers),
                config_opens: state.config_opens + u64::from(tab.is_some()),
                config_tab: tab.unwrap_or(state.config_tab),
                ..state
            }
        }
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
        UiAction::OpenTrust => UiState {
            trust_opens: state.trust_opens + u64::from(state.trust == TrustRequest::Closed),
            trust: TrustRequest::Asking,
            ..state
        },
        UiAction::CloseTrust => UiState {
            trust: TrustRequest::Closed,
            ..state
        },
        UiAction::AwaitTrust(key, trust) => UiState {
            trust: match state.trust {
                TrustRequest::Closed => TrustRequest::Closed,
                TrustRequest::Asking | TrustRequest::Awaiting(..) => {
                    TrustRequest::Awaiting(key, trust)
                }
            },
            ..state
        },
        UiAction::OpenProjectServers => UiState {
            project_servers_opens: state.project_servers_opens
                + u64::from(!state.project_servers_open),
            project_servers_open: true,
            ..state
        },
        UiAction::CloseProjectServers => UiState {
            project_servers_open: false,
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
        UiAction::Keymap(keymap) => UiState {
            key_hints: KeyHints::of(&keymap),
            keymap,
            ..state
        },
        UiAction::ProviderModels {
            provider_table,
            model_names,
        } => UiState {
            provider_table: Arc::new(provider_table),
            model_names: Arc::new(model_names),
            ..state
        },
        UiAction::KeyPending(chord) => {
            let mut chords = state.pending.map(|pending| pending.0).unwrap_or_default();
            chords.push(chord);
            UiState {
                pending: Some(Pending(chords)),
                ..state
            }
        }
        UiAction::ClearPending => UiState {
            pending: None,
            ..state
        },
        UiAction::Inspect(inspected) => UiState {
            transcript: if inspected == state.inspected {
                state.transcript
            } else {
                state.transcript.leave_child()
            },
            inspected,
            ..state
        },
        UiAction::CopyFinished(notice) => UiState {
            copy: Some(notice),
            ..state
        },
        UiAction::SelectionStarted => UiState {
            transcript: state.transcript.in_mode(Some(TranscriptMode::Selection)),
            ..state
        },
        UiAction::StartSelect => UiState {
            transcript: state.transcript.in_mode(Some(TranscriptMode::Select)),
            ..state
        },
        UiAction::ClearSelection => UiState {
            transcript: state.transcript.in_mode(None),
            ..state
        },
        UiAction::ReadFrom(position) => UiState {
            transcript: state.transcript.read_from(state.inspected, position),
            ..state
        },
        // Scrollback Mode follows a sent message from the Transcript's own Enter alone.
        UiAction::MessageSent => match state.display_mode {
            DisplayMode::Scrollback => state,
            DisplayMode::Fullscreen => UiState {
                transcript: state
                    .transcript
                    .read_from(state.inspected, Position::Latest),
                ..state
            },
        },
        UiAction::FocusList => UiState {
            list_focus: true,
            ..state
        },
        UiAction::BlurList => UiState {
            list_focus: false,
            ..state
        },
        UiAction::ForgetChildren => UiState {
            inspected: None,
            transcript: TranscriptState::default(),
            list_focus: false,
            ..state
        },
    }
}

/// Selector: the launch-time display mode.
pub(crate) fn display_mode(state: &UiState) -> DisplayMode {
    state.display_mode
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

/// Selector: the user's key bindings.
pub(crate) fn keymap(state: &UiState) -> Arc<Keymap> {
    state.keymap.clone()
}

/// Selector: the Provider Profiles the picker and `/config` list models from.
pub(crate) fn provider_table(state: &UiState) -> Arc<ProviderTable> {
    state.provider_table.clone()
}

/// Selector: the model names of each models.dev provider.
pub(crate) fn model_names(state: &UiState) -> Arc<ModelNames> {
    state.model_names.clone()
}

/// Selector: the keys the hints name.
pub(crate) fn key_hints(state: &UiState) -> KeyHints {
    state.key_hints.clone()
}

/// Selector: the Key Sequence the Composer is waiting to see finished, if any.
pub(crate) fn pending(state: &UiState) -> Option<Pending> {
    state.pending.clone()
}

/// Selector: the Exit Confirmation is open at `now` and `draft` is the draft it was armed on, so
/// any edit of the draft cancels it.
pub(crate) fn exit_armed(state: &UiState, now: Instant, draft: &Arc<str>) -> bool {
    state.exit.is_armed_on(now, draft)
}

/// Selector: the child being viewed, `None` for main.
pub(crate) fn inspected(state: &UiState) -> Option<Uuid> {
    state.inspected
}

/// Selector: whether the Agent List has asked for the keys.
pub(crate) fn list_focus(state: &UiState) -> bool {
    state.list_focus
}

/// Selector: how many times the Config Prompt was opened, the tab the last opening starts on, and
/// the providers it lists while open.
pub(crate) fn config_opening(state: &UiState) -> (u64, ConfigTab, Option<Vec<ProviderStatus>>) {
    (state.config_opens, state.config_tab, state.config.clone())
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

/// Selector: whether the Trust Prompt is open.
pub(crate) fn trust_open(state: &UiState) -> bool {
    state.trust != TrustRequest::Closed
}

/// Selector: the Trust Prompt answer whose fresh Session awaits the published config.
pub(crate) fn trust_awaited(state: &UiState) -> Option<(TrustKey, DirectoryTrust)> {
    match &state.trust {
        TrustRequest::Awaiting(key, trust) => Some((key.clone(), *trust)),
        TrustRequest::Closed | TrustRequest::Asking => None,
    }
}

/// Selector: how many times the Trust Prompt was opened from closed.
pub(crate) fn trust_opens(state: &UiState) -> u64 {
    state.trust_opens
}

/// Selector: whether the Project Servers Prompt is open.
pub(crate) fn project_servers_open(state: &UiState) -> bool {
    state.project_servers_open
}

/// Selector: how many times the Project Servers Prompt was opened from closed.
pub(crate) fn project_servers_opens(state: &UiState) -> u64 {
    state.project_servers_opens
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
