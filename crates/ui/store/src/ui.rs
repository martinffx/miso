//! The UI Store: a concrete reducer for the UI facts the root layout and several Components
//! share. It holds the terminal size, whether the Checklist is expanded, and the facts the footer,
//! the Activity Row and the Runtime act on (the frame's phase, the Git Snapshot, the Exit
//! Confirmation, whether to quit, the active theme), each written by the event that changes it.

use crate::agent::ReviewKey;
use crate::turn::{TurnAction, TurnState};
use chrono::{DateTime, Utc};
use miso_core::config::ThemeName;
use miso_core::config::{DirectoryTrust, ModelNames, ProviderTable, SpinnerVerbs, TrustKey};
use miso_core::git_snapshot::GitSnapshot;
use miso_core::keymap::{Chord, KeyAction, Keymap};
use miso_core::protocol::ProviderStatus;
use miso_core::types::Excerpt;
use miso_core::view_state::{CursorStyle, ExitConfirmation, ListCursor, Position, Verbosity};
use semver::Version;
use std::sync::{Arc, LazyLock};
use std::time::Instant;
use uuid::Uuid;

mod picker;
mod transcript;

pub use picker::PickerKind;
pub use picker::{
    PickerKey, PickerRequest, PickerRequests, modal_picker_open, picker_keys, picker_open,
    picker_opens, picker_providers,
};
pub use transcript::COPY_NOTICE_WINDOW;
pub use transcript::{
    CopyId, CopyNotice, CopyResult, TranscriptMode, TranscriptState, copy_notice, footer_selected,
    last_copy, transcript_held, transcript_mode, transcript_position, transcript_selected,
};

/// The size used until the terminal has been read, and when it cannot be.
pub(crate) const FALLBACK_TERMINAL_SIZE: (u16, u16) = (0, 24);

/// The chords of a Key Sequence pressed so far, which the Composer is waiting to finish. Never
/// empty: no chords pressed is no `Pending`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending(Vec<Chord>);

impl Pending {
    pub fn chords(&self) -> &[Chord] {
        &self.0
    }
}

/// The keys the hints name, as the Keymap spells them, worked out once when the Keymap is set so
/// the selectors stay O(1); `None` is an unbound action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHints {
    /// The key that cancels, which also confirms the exit.
    pub exit: Option<Arc<str>>,
    /// The key that cycles the mode.
    pub cycle: Option<Arc<str>>,
    /// The key that toggles the Checklist.
    pub checklist_toggle: Option<Arc<str>>,
    /// The key that sends the queued messages now.
    pub send_queued: Option<Arc<str>>,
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
            send_queued: key(KeyAction::SendQueued),
        }
    }
}

impl Default for KeyHints {
    fn default() -> Self {
        Self::of(&Keymap::default())
    }
}

/// Which tab the Usage and Context Panel opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageTab {
    Usage,
    Context,
}

/// A tab of the Config Prompt. It lives here so that an action can name one without the store
/// importing the component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigTab {
    General,
    Model,
    Permissions,
    Tools,
    Mcp,
}

/// Where the Trust Prompt stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TrustRequest {
    #[default]
    Closed,
    /// The prompt is open.
    Asking,
    /// Open, with an answer sent from a Session with no turns, whose fresh Session waits until
    /// the published config shows it, so the new root reads the decision.
    Awaiting(TrustKey, DirectoryTrust),
}

/// Normal can lead back to Quiet or show more detail in Verbose.
#[derive(Debug, Clone, Copy, Default)]
enum Detail {
    Quiet,
    NormalFromQuiet,
    #[default]
    Normal,
    Verbose,
}

/// What the UI Store knows.
#[derive(Debug, Clone)]
pub struct UiState {
    /// The terminal's `(width, height)` as of the latest `Resized`.
    pub size: (u16, u16),
    /// The Checklist shows every todo instead of the compact few. The root layout needs it to
    /// size the Checklist, so it lives here.
    pub checklist_expanded: bool,
    detail: Detail,
    /// The animation phase of the current frame, written once at the start of each frame; 0
    /// before the first.
    pub phase: usize,
    /// The wall-clock time of the current frame, written with `phase`; the Unix epoch before the
    /// first. The Activity Row measures elapsed time against it, and Picks
    /// are dated by it.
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
    pub theme: ThemeName,
    /// How the text cursor looks, written at startup, by `/reload` and by `/config`.
    pub cursor: CursorStyle,
    /// The child being viewed, `None` for main.
    pub inspected: Option<Uuid>,
    /// Where the Transcript is read from.
    pub transcript: TranscriptState,
    /// The last copy to end, which the Mode Line reports for a moment.
    pub copy: Option<CopyNotice>,
    /// The row highlighted in the Agent List while it asks for the keys, `None` when it does not.
    /// The Screen gives it them only while the list shows and nothing with priority has them.
    pub list_cursor: Option<ListCursor>,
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
    /// Each opening gives the View a fresh visit, even when it opens on the same tab.
    pub usage_context: Option<Arc<UsageTab>>,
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
    /// The release the open Update Prompt asks about, `None` while it is closed.
    pub update: Option<Version>,
    /// How many times the Update Prompt was opened: the prompt resets when this moves.
    pub update_opens: u64,
    /// What was asked of the pickers.
    pub picker: PickerRequests,
    /// The user's key bindings, set once at startup.
    pub keymap: Arc<Keymap>,
    /// The keys the hints name, from `keymap`.
    pub key_hints: KeyHints,
    /// The start of a Key Sequence the Composer is waiting to see finished.
    pub pending: Option<Pending>,
    /// The Plan Review whose draft the user asked to edit, until the Runtime takes it.
    pub edit_plan: Option<ReviewKey>,
}

/// The defaults that cost something to build. `UiStore::dispatch` takes the state and so makes a
/// default one, several times a frame.
static DEFAULTS: LazyLock<(Arc<ProviderTable>, Arc<Keymap>, KeyHints)> = LazyLock::new(|| {
    (
        Arc::new(ProviderTable::built_in()),
        Arc::new(Keymap::default()),
        KeyHints::default(),
    )
});

impl Default for UiState {
    fn default() -> Self {
        let (provider_table, keymap, key_hints) = &*DEFAULTS;
        Self {
            size: FALLBACK_TERMINAL_SIZE,
            checklist_expanded: false,
            detail: Detail::default(),
            phase: 0,
            now: DateTime::UNIX_EPOCH,
            // Only config defaults to verbs on, so a UI that was told nothing says `working...`.
            spinner_verbs: SpinnerVerbs::Off,
            git: None,
            exit: ExitConfirmation::Disarmed,
            quit: false,
            turn: TurnState::default(),
            theme: ThemeName::default(),
            cursor: CursorStyle::default(),
            inspected: None,
            transcript: TranscriptState::default(),
            copy: None,
            list_cursor: None,
            provider_table: provider_table.clone(),
            model_names: Arc::new(ModelNames::default()),
            config: None,
            config_opens: 0,
            config_tab: ConfigTab::General,
            usage_context: None,
            permissions_open: false,
            permissions_opens: 0,
            trust: TrustRequest::Closed,
            trust_opens: 0,
            project_servers_open: false,
            project_servers_opens: 0,
            update: None,
            update_opens: 0,
            picker: PickerRequests::default(),
            keymap: keymap.clone(),
            key_hints: key_hints.clone(),
            pending: None,
            edit_plan: None,
        }
    }
}

/// Everything that changes the UI Store.
#[derive(Debug, Clone)]
pub enum UiAction {
    /// The terminal was read and has this `(width, height)`.
    Resized(u16, u16),
    /// Ctrl-T: expand a compact Checklist or collapse an expanded one.
    ToggleChecklist,
    /// The starting level for this launch.
    Verbosity(Verbosity),
    /// Ctrl-O: switch between the starting level and its neighbour.
    ToggleVerbosity,
    /// The Checklist goes back to compact (a new Session, no todos, or a permission prompt).
    CollapseChecklist,
    /// A frame began in this animation phase, at this wall-clock time.
    Phase {
        phase: usize,
        now: DateTime<Utc>,
    },
    /// The startup config says what the Activity Row shows for a working turn.
    SpinnerVerbs(SpinnerVerbs),
    /// A probe returned this Git Snapshot.
    Git(GitSnapshot),
    /// The Exit Confirmation window opened at `at`, on this draft.
    ArmExit {
        at: Instant,
        draft: Arc<str>,
    },
    /// The Exit Confirmation window closed.
    DisarmExit,
    /// Miso is to quit, or not.
    Quit(bool),
    /// The turn summary's history changed.
    Turn(TurnAction),
    /// This theme is now active.
    Theme(ThemeName),
    /// The text cursor now looks like this.
    Cursor(CursorStyle),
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
    /// Ctrl+G asked to edit this Plan Review's draft, or the request was taken.
    EditPlan(Option<ReviewKey>),
    /// Views this child, or main for `None`. Another view opens at its latest output.
    Inspect(Option<Uuid>),
    /// The Transcript is read from here.
    ReadFrom(Position),
    /// A copy ended.
    CopyFinished(CopyNotice),
    /// What the Transcript does besides being read. `None` ends a selection and leaves select
    /// mode or find: the Transcript drops what it held.
    TranscriptMode(Option<TranscriptMode>),
    /// A mouse selection below the Transcript takes the next Esc until it ends.
    FooterSelected(bool),
    /// A message was sent to the Viewed Agent: the Transcript follows its output again.
    MessageSent,
    /// Down from an empty Composer: the Agent List asks for the keys, its cursor on the Viewed
    /// Agent.
    FocusList,
    /// The cursor highlights this row, if the Agent List has asked for the keys.
    MoveListCursor(ListCursor),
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
    OpenUsageContext(UsageTab),
    CloseUsageContext,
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
    /// A newer release is to be asked about: the Update Prompt opens.
    OpenUpdate(Version),
    /// The Update Prompt closed.
    CloseUpdate,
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
            transcript: if state.size == (width, height) {
                state.transcript
            } else {
                state.transcript.select_footer(false)
            },
            size: (width, height),
            ..state
        },
        UiAction::ToggleChecklist => UiState {
            checklist_expanded: !state.checklist_expanded,
            ..state
        },
        UiAction::Verbosity(level) => UiState {
            detail: match level {
                Verbosity::Quiet => Detail::Quiet,
                Verbosity::Verbose => Detail::Verbose,
                Verbosity::Normal => Detail::Normal,
            },
            ..state
        },
        UiAction::ToggleVerbosity => UiState {
            detail: match state.detail {
                Detail::Quiet => Detail::NormalFromQuiet,
                Detail::NormalFromQuiet => Detail::Quiet,
                Detail::Normal => Detail::Verbose,
                Detail::Verbose => Detail::Normal,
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
        UiAction::OpenUsageContext(tab) => UiState {
            usage_context: Some(Arc::new(tab)),
            ..state
        },
        UiAction::CloseUsageContext => UiState {
            usage_context: None,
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
        UiAction::OpenUpdate(version) => UiState {
            update: Some(version),
            update_opens: state.update_opens + 1,
            ..state
        },
        UiAction::CloseUpdate => UiState {
            update: None,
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
        UiAction::Theme(theme) => UiState { theme, ..state },
        UiAction::Cursor(cursor) => UiState { cursor, ..state },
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
        UiAction::EditPlan(edit_plan) => UiState { edit_plan, ..state },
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
        UiAction::TranscriptMode(mode) => UiState {
            transcript: state.transcript.in_mode(mode),
            ..state
        },
        UiAction::FooterSelected(selected) => UiState {
            transcript: state.transcript.select_footer(selected),
            ..state
        },
        UiAction::ReadFrom(position) => UiState {
            transcript: state.transcript.read_from(state.inspected, position),
            ..state
        },
        UiAction::MessageSent => UiState {
            transcript: state
                .transcript
                .read_from(state.inspected, Position::Latest),
            ..state
        },
        UiAction::FocusList => UiState {
            list_cursor: Some(ListCursor::on(state.inspected)),
            ..state
        },
        UiAction::MoveListCursor(cursor) => UiState {
            list_cursor: state.list_cursor.map(|_| cursor),
            ..state
        },
        UiAction::BlurList => UiState {
            list_cursor: None,
            ..state
        },
        UiAction::ForgetChildren => UiState {
            inspected: None,
            transcript: TranscriptState::default(),
            list_cursor: None,
            ..state
        },
    }
}

/// Selector: the terminal's `(width, height)`.
pub fn terminal_size(state: &UiState) -> (u16, u16) {
    state.size
}

/// Selector: the animation phase of the current frame.
pub fn phase(state: &UiState) -> usize {
    state.phase
}

/// Selector: whether Miso is to quit.
pub fn quit(state: &UiState) -> bool {
    state.quit
}

/// Selector: whether the Checklist is expanded.
pub fn checklist_expanded(state: &UiState) -> bool {
    state.checklist_expanded
}

/// Selector: the level drawn in the Transcript.
pub fn verbosity(state: &UiState) -> Verbosity {
    match state.detail {
        Detail::Quiet => Verbosity::Quiet,
        Detail::NormalFromQuiet | Detail::Normal => Verbosity::Normal,
        Detail::Verbose => Verbosity::Verbose,
    }
}

/// Selector: the active theme.
pub fn active_theme(state: &UiState) -> ThemeName {
    state.theme
}

/// Selector: how the text cursor looks.
pub fn cursor_style(state: &UiState) -> CursorStyle {
    state.cursor
}

/// Selector: the user's key bindings.
pub fn keymap(state: &UiState) -> Arc<Keymap> {
    state.keymap.clone()
}

/// Selector: the Provider Profiles the picker and `/config` list models from.
pub fn provider_table(state: &UiState) -> Arc<ProviderTable> {
    state.provider_table.clone()
}

/// Selector: the model names of each models.dev provider.
pub fn model_names(state: &UiState) -> Arc<ModelNames> {
    state.model_names.clone()
}

/// Selector: the keys the hints name.
pub fn key_hints(state: &UiState) -> KeyHints {
    state.key_hints.clone()
}

/// Selector: the Key Sequence the Composer is waiting to see finished, if any.
pub fn pending(state: &UiState) -> Option<Pending> {
    state.pending.clone()
}

/// Selector: the Exit Confirmation is open at `now` and `draft` is the draft it was armed on, so
/// any edit of the draft cancels it.
pub fn exit_armed(state: &UiState, now: Instant, draft: &Arc<str>) -> bool {
    state.exit.is_armed_on(now, draft)
}

/// Selector: the child being viewed, `None` for main.
pub fn inspected(state: &UiState) -> Option<Uuid> {
    state.inspected
}

/// Selector: the row the Agent List's cursor was put on, `None` unless it has asked for the keys.
/// `screen::highlighted` is the row it is on now.
pub fn list_cursor(state: &UiState) -> Option<ListCursor> {
    state.list_cursor
}

/// Selector: how many times the Config Prompt was opened, the tab the last opening starts on, and
/// the providers it lists while open.
pub fn config_opening(state: &UiState) -> (u64, ConfigTab, Option<Vec<ProviderStatus>>) {
    (state.config_opens, state.config_tab, state.config.clone())
}

/// Selector: whether the Config Prompt is open.
pub fn config_open(state: &UiState) -> bool {
    state.config.is_some()
}

/// Selector: the opening request shared by the Screen and the View.
pub fn usage_context(state: &UiState) -> Option<Arc<UsageTab>> {
    state.usage_context.clone()
}

/// Selector: whether the `/permissions` panel is open.
pub fn permissions_open(state: &UiState) -> bool {
    state.permissions_open
}

/// Selector: how many times the panel was opened from closed.
pub fn permissions_opens(state: &UiState) -> u64 {
    state.permissions_opens
}

/// Selector: whether the Trust Prompt is open.
pub fn trust_open(state: &UiState) -> bool {
    state.trust != TrustRequest::Closed
}

/// Selector: the Trust Prompt answer whose fresh Session awaits the published config.
pub fn trust_awaited(state: &UiState) -> Option<(TrustKey, DirectoryTrust)> {
    match &state.trust {
        TrustRequest::Awaiting(key, trust) => Some((key.clone(), *trust)),
        TrustRequest::Closed | TrustRequest::Asking => None,
    }
}

/// Selector: how many times the Trust Prompt was opened from closed.
pub fn trust_opens(state: &UiState) -> u64 {
    state.trust_opens
}

/// Selector: whether the Project Servers Prompt is open.
pub fn project_servers_open(state: &UiState) -> bool {
    state.project_servers_open
}

/// Selector: how many times the Project Servers Prompt was opened from closed.
pub fn project_servers_opens(state: &UiState) -> u64 {
    state.project_servers_opens
}

/// Selector: the release the open Update Prompt asks about.
pub fn update_offered(state: &UiState) -> Option<Version> {
    state.update.clone()
}

/// Selector: how many times the Update Prompt was opened.
pub fn update_opens(state: &UiState) -> u64 {
    state.update_opens
}

/// The reducer state.
#[derive(Debug, Default)]
pub struct UiStore {
    state: UiState,
}

impl UiState {
    /// The frame's clock in whole seconds while a shell call of `session` runs, else `None`. Only a
    /// running shell publishes a start time, and settling removes it, so a Session with none leaves
    /// the clock unread.
    pub fn shell_clock_secs(&self, session: &Excerpt) -> Option<i64> {
        session
            .live()
            .tool_progress()
            .values()
            .any(|progress| progress.started_at.is_some())
            .then(|| self.now.timestamp())
    }
}

impl UiStore {
    pub fn select<T>(&self, selector: impl FnOnce(&UiState) -> T) -> T {
        selector(&self.state)
    }

    pub fn dispatch(&mut self, action: UiAction) {
        self.state = reduce(std::mem::take(&mut self.state), action);
    }
}

#[cfg(test)]
mod tests;
