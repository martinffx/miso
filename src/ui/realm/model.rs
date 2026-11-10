use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use crate::agent::protocol::AcceptedSubmission;
use crate::agent::protocol::Builtin;
use crate::agent::protocol::{Command, Decision, DecisionRejection, FileReferenceFailureReason};
use crate::agent::protocol::{ProviderEntry, UiPicker};
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::types::{PromptFailure, RestoredUserTurn, Session, TurnStatus};
use crate::auth::CredentialStatus;
use crate::config::{ModelId, ProviderKind};
use crate::identity::Same;
use crate::ui::realm::agents::{InspectAction, SessionTurns, TickReprojectionMemo};
use crate::ui::realm::components::activity::{ActivityRow, activity_props};
use crate::ui::realm::components::agent_blocks::{AgentBlocks, agent_blocks_props};
use crate::ui::realm::components::composer::COMPOSER_CMD_RESET_CURSOR;
use crate::ui::realm::components::composer::{COMPOSER_LOCKED_ATTR, COMPOSER_SET_TEXT_CURSOR_ATTR};
use crate::ui::realm::components::inspector::{AgentInspector, INSPECTOR_CMD_RESET_SCROLL};
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::permission_prompt::{ApprovalMount, PermissionPrompt};
use crate::ui::realm::components::permissions::PermissionsPanel;
use crate::ui::realm::components::prompt::{Clock, is_focus_prompt_key, system_clock};
use crate::ui::realm::components::question_prompt::{QuestionMount, QuestionPrompt};
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::components::todos::{
    CHECKLIST_CMD_PAGE_DOWN, CHECKLIST_CMD_PAGE_UP, CHECKLIST_CMD_RESET_SCROLL, Checklist,
    checklist_props,
};
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, COMPOSER_CMD_FILE_PICKER_ACTIVE, COMPOSER_CMD_PICKER_ACTIVE,
    COMPOSER_CMD_PICKER_INACTIVE, COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR, COMPOSER_THEME_ATTR,
    Composer, GlobalEvents,
};
use crate::ui::realm::composer_history::ComposerHistory;
use crate::ui::realm::file_reference::{
    FileReference, FileReferenceSearchOptions, discover_file_references_with_git_timeout_until,
    rank_file_references,
};
use crate::ui::realm::footer::{ExitConfirmation, GitSnapshot};
use crate::ui::realm::git_probe::{self, GitProbeFn, ProbeSchedule};
use crate::ui::realm::projection::render_session_lines_with_style_and_tick;
use crate::ui::realm::prompts::{
    AppliedPrompt, ApprovalCall, ItemState, Owner, WaitingQuestion, waiting_sessions,
};
use crate::ui::realm::slash::{
    ModeCatalogEntry, PickerItem, PickerKind, PickerState, mode_catalog, model_catalog,
    render_modal, render_picker_inline, theme_catalog,
};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::{
    AppEvent, BackgroundSender, Id, InterruptSource, RealmApp, TurnSummary, UiMsg,
};
use crate::ui::store::agent::AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
use crate::ui::store::cursors::{ChecklistMove, StepCursors};
use crate::ui::store::screen::{Base, Keys, PromptKind, Screen, screen};
use crate::ui::store::turn::{
    SessionTurn, SessionTurnMemo, ShownTurn, TurnAction, TurnInputs, TurnOverride, shown_turn,
};
use crate::ui::store::ui::{
    ActivityFacts, AgentBlocksFacts, FooterFacts, PromptAction, UiAction, terminal_size,
};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{
    Activity, ActivityProps, AgentBlocksView, ChecklistView, InspectorView, PermissionsSources,
    StreamSection, SyncInputs,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute, PropPayload, PropValue};
use tuirealm::subscription::{EventClause, Sub, SubClause};

const MIN_STREAM_HEIGHT: u16 = 1;
/// Most rows the permission prompt may take above the composer.
const PROMPT_MAX_HEIGHT: u16 = 28;
/// Shown once in the startup banner: approved shell commands are not sandboxed (ADR-0001).
const UNSANDBOXED_WARNING: &str = "Approved commands run unsandboxed with full OS authority.";

/// Fewest rows a prompt needs to be usable above the composer: borders, a banner, the footer, a
/// few options and a few rows of the call. Below this it takes the whole frame.
const PROMPT_MIN_ROWS: u16 = 12;
/// The frame clock: the Tick that draws.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long one animation phase lasts: one spinner frame, one half of the inspector title pulse.
const PHASE_PERIOD: Duration = Duration::from_millis(250);
const STREAM_COMPOSER_GAP_HEIGHT: u16 = 1;
const ACTIVITY_HEIGHT: u16 = 1;
const STATUS_HEIGHT: u16 = 1;
const MODE_LINE_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;
const MAX_PICKER_STATUS_HEIGHT: u16 = 10;

/// What the prompt above the composer shows.
enum Shown {
    Calls(Owner, Vec<(ApprovalCall, ItemState)>),
    Question(WaitingQuestion, ItemState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutMetrics {
    viewport_height: u16,
    stream_height: u16,
    stream_composer_gap_height: u16,
    activity_height: u16,
    todo_height: u16,
    agents_height: u16,
    prompt_height: u16,
    composer_height: u16,
    status_height: u16,
    mode_line_height: u16,
}

/// Heights of the two footer rows under the Composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FooterRows {
    status: u16,
    mode_line: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutAreas {
    stream: ratatui::layout::Rect,
    activity: ratatui::layout::Rect,
    todos: ratatui::layout::Rect,
    agents: ratatui::layout::Rect,
    prompt: ratatui::layout::Rect,
    composer: ratatui::layout::Rect,
    status: ratatui::layout::Rect,
    mode_line: ratatui::layout::Rect,
}

#[derive(Default)]
struct FileReferenceSearchState {
    pending: Option<(u64, PathBuf)>,
    running: bool,
}

impl FileReferenceSearchState {
    fn enqueue(&mut self, generation: u64, root: PathBuf) -> bool {
        self.pending = Some((generation, root));
        if self.running {
            false
        } else {
            self.running = true;
            true
        }
    }

    fn take_or_stop(&mut self) -> Option<(u64, PathBuf)> {
        let pending = self.pending.take();
        if pending.is_none() {
            self.running = false;
        }
        pending
    }

    fn stop(&mut self) {
        self.running = false;
    }
}

struct FileReferenceSearchWorker {
    state: Arc<Mutex<FileReferenceSearchState>>,
}

impl Drop for FileReferenceSearchWorker {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .stop();
    }
}

/// The shell Permission Rules the panel shows read-only, and where the Config ones came from.
/// The live Session rules are not here: they come from the root session snapshot, so the panel
/// always reflects what the agent actually enforces.
#[derive(Debug, Clone)]
pub struct PermissionsOverview {
    pub defaults: Vec<crate::agent::shell_permissions::PermissionRule>,
    pub config: Vec<crate::agent::shell_permissions::PermissionRule>,
    pub config_path: std::path::PathBuf,
    pub read_roots: Vec<std::path::PathBuf>,
}

impl Default for PermissionsOverview {
    fn default() -> Self {
        Self {
            defaults: crate::agent::shell_permissions::default_rules(),
            config: Vec::new(),
            config_path: std::path::PathBuf::new(),
            read_roots: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartupSelectionMetadata {
    pub skills: Arc<crate::skills::SkillCatalog>,
    pub provider_profile: String,
    pub current_model: String,
    pub current_theme: String,
    pub current_working_directory: String,
    pub modes: Vec<ModeCatalogEntry>,
    pub current_mode: String,
    pub file_reference_git_timeout_ms: u64,
    pub permissions: PermissionsOverview,
}

impl StartupSelectionMetadata {
    /// The model as the picker catalog spells it: OpenAI entries carry their `openai/` prefix,
    /// OpenRouter entries are the model as typed.
    pub fn picker_model_name(model: &ModelId) -> String {
        match model.provider() {
            ProviderKind::OpenAi => model.to_string(),
            ProviderKind::OpenRouter => model.model().to_string(),
        }
    }
}

impl Default for StartupSelectionMetadata {
    fn default() -> Self {
        Self {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "openai/gpt-5.5".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: PermissionsOverview::default(),
        }
    }
}

fn canonical_theme_name(theme_name: &str) -> &'static str {
    match theme_name {
        "catppuccin" => "catppuccin",
        "dracula" => "dracula",
        "gruvbox" => "gruvbox",
        "solarized" => "solarized",
        _ => "default",
    }
}

fn theme_name_for(theme: &UiTheme, configured_name: &str) -> String {
    let canonical = canonical_theme_name(configured_name);
    if *theme == crate::ui::theme::resolve(canonical) {
        return canonical.to_string();
    }

    for candidate in ["catppuccin", "dracula", "gruvbox", "solarized"] {
        if *theme == crate::ui::theme::resolve(candidate) {
            return candidate.to_string();
        }
    }

    "default".to_string()
}

/// A Composer submission sent to the Agent and not yet answered. One value
/// carries what the UI needs to keep the Composer locked and to react to the
/// matching result.
struct AwaitingSubmission {
    id: uuid::Uuid,
    source: SubmissionSource,
}

/// Where a submission's text came from, which decides what acceptance clears.
enum SubmissionSource {
    /// Composer Enter. The exact text sent is cleared on acceptance, but only
    /// while the Composer still holds it.
    Composer { draft: String },
    /// A built-in chosen in the Command Picker. The Composer holds the draft
    /// the user had before opening the picker, which acceptance leaves alone.
    Picker,
}

/// What the Composer shows while the slash picker is browsing: the literal
/// query being typed, or the row last moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandPreview {
    Query,
    Selection,
}

/// Where the Composer cursor goes when the model replaces its text. `Start` and
/// `AfterToken` are only honoured for single-line text; multi-line text always
/// ends with the cursor at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorPlacement {
    Start,
    End,
    /// Just after the first `n` characters, e.g. a slash command and its separator.
    AfterToken(usize),
}

impl CursorPlacement {
    fn offset(self, text: &str) -> usize {
        debug_assert!(
            self == Self::End || !text.contains('\n'),
            "{self:?} is only honoured for single-line text"
        );
        match self {
            Self::Start => 0,
            Self::End => text.chars().count(),
            Self::AfterToken(n) => n,
        }
    }
}

/// What Enter does in the slash picker. Built-ins take no arguments, so they
/// run at once; Skills and unmatched queries become editable Composer text.
enum CommandChoice {
    RunBuiltin(String),
    Insert(String),
}

/// The slash picker together with the Composer draft it edits. The draft
/// exists only while the picker does, so it can always be restored. The
/// Composer opens this picker only at the start of a single-line draft, so
/// the command is inserted at index 0.
struct CommandPicker {
    state: PickerState,
    draft: String,
    preview: CommandPreview,
    /// Values of the built-in rows; every other row is a Skill.
    builtins: std::collections::HashSet<String>,
}

impl CommandPicker {
    /// The command text a selection commits: the highlighted row, or the
    /// literal query when nothing matches.
    fn committed_token(&self) -> String {
        match self.state.selected_item() {
            Some(item) => format!("/{} ", item.value),
            None => format!("/{}", self.state.query()),
        }
    }

    /// What committing the current selection does.
    fn choice(&self) -> CommandChoice {
        match self.state.selected_item() {
            Some(item) if self.builtins.contains(&item.value) => {
                CommandChoice::RunBuiltin(format!("/{}", item.value))
            }
            _ => CommandChoice::Insert(self.committed_token()),
        }
    }

    /// The Composer text and cursor offset for the current browsing state.
    fn preview_text(&self) -> (String, usize) {
        let token = match self.preview {
            CommandPreview::Query => format!("/{}", self.state.query()),
            CommandPreview::Selection => self.committed_token(),
        };
        Self::compose(&token, &self.draft)
    }

    /// The command followed by the draft, separated by a space when needed,
    /// with the cursor right after the command.
    fn compose(token: &str, draft: &str) -> (String, usize) {
        let separator = if draft.is_empty() || token.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let cursor = token.chars().count() + separator.len();
        (format!("{token}{separator}{draft}"), cursor)
    }
}

/// The open picker. A Composer Picker (`Commands`, `References`) edits the
/// draft in place and leaves the Composer visible. A `Modal` takes input
/// without touching the draft, so the Composer is hidden while it is open.
enum ActivePicker {
    Commands(CommandPicker),
    References(PickerState),
    Modal(PickerState),
    /// `/provider`: a Modal chain of two steps. Dropping it ends the chain.
    ProviderPicker(ProviderPicker),
}

/// The steps of `/provider`: choose a provider, then one of its models.
enum ProviderPicker {
    ChooseProvider {
        state: PickerState,
        entries: Vec<ProviderEntry>,
    },
    ChooseModel {
        state: PickerState,
        provider: ProviderKind,
    },
}

impl ActivePicker {
    fn state(&self) -> &PickerState {
        match self {
            Self::Commands(command) => &command.state,
            Self::References(state) | Self::Modal(state) => state,
            Self::ProviderPicker(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state, .. },
            ) => state,
        }
    }

    fn state_mut(&mut self) -> &mut PickerState {
        match self {
            Self::Commands(command) => &mut command.state,
            Self::References(state) | Self::Modal(state) => state,
            Self::ProviderPicker(
                ProviderPicker::ChooseProvider { state, .. }
                | ProviderPicker::ChooseModel { state, .. },
            ) => state,
        }
    }

    fn is_modal(&self) -> bool {
        matches!(self, Self::Modal(_) | Self::ProviderPicker(_))
    }
}

pub struct Model<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    /// The seam to the Agent: the Session it publishes (the root Session comes from here,
    /// never from events) and the Commands sent to it.
    agent: Shared<AgentStore>,
    /// Shared UI facts; the terminal size is read into it once per frame.
    ui: Shared<UiStore>,
    #[cfg(test)]
    publisher: Option<TestPublisher>,
    latest_session: Option<Session>,
    agents: super::agents::AgentViews,
    /// The permission prompt, shared with its mounted component, which draws it and takes its
    /// keys; the Model pushes the shown calls in and reads the height and whether it was drawn.
    permission_prompt: Shared<PermissionPrompt>,
    /// The calls the permission prompt shows, with the session that owns them.
    prompt_calls: Option<(Owner, Vec<(ApprovalCall, ItemState)>)>,
    /// The cursor of each named step of `observe_session`.
    cursors: StepCursors,
    /// The Checklist's wrapped rows, shared with its Component so the layout reads their height.
    checklist_rows: Shared<ChecklistView>,
    /// The agent blocks' view, shared with their Component; the layout reads its height.
    agent_blocks: Shared<AgentBlocksView>,
    /// The Agent Inspector's view, shared with its Component, which owns the scroll.
    inspector: Shared<InspectorView>,
    awaiting: Option<AwaitingSubmission>,
    /// Accepted Composer submissions for this Miso run, across Sessions.
    history: ComposerHistory,
    agent_disconnected: bool,
    buffered_restorations: Vec<(uuid::Uuid, Vec<RestoredUserTurn>)>,
    inserted_restorations: HashSet<(uuid::Uuid, uuid::Uuid)>,
    /// The last preparation failures shown, so a published list is acted on once.
    handled_preparation: std::collections::HashMap<uuid::Uuid, u64>,
    /// The prompt failures already acted on, by prompt; see `apply_prompt_failures`.
    handled_prompt_failures:
        std::collections::HashMap<crate::agent::types::PromptKey, Arc<PromptFailure>>,
    /// The Stream Section: the Model plans it and commits its stable lines to scrollback; its
    /// Component draws the live tail.
    stream: Shared<StreamSection>,
    /// Whether the root Session has a running reasoning item, so the Stream Section reads the
    /// animation phase; scanned once per root turns vector, not once per frame.
    root_needs_tick: TickReprojectionMemo,
    /// What the Session says about the turn, scanned once per root and shared with the Activity
    /// Row. The turn summary itself is derived (`store::turn`); its history lives in the UI Store.
    session_turn: Shared<SessionTurnMemo>,
    /// When the animation phase counts from; see `Model::phase`.
    animation_start: Instant,
    composer_line_count: usize,
    git: Option<GitSnapshot>,
    git_probe: Option<GitProbeFn>,
    git_schedule: ProbeSchedule,
    clock: Clock,
    /// When the last frame Tick finished drawing, so Ticks that stacked up behind a slow frame
    /// are merged into it instead of each drawing again.
    last_tick_frame: Option<Instant>,
    exit: ExitConfirmation,
    quit: bool,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    theme: UiTheme,
    theme_name: String,
    selection_metadata: StartupSelectionMetadata,
    pending_model: Option<ModelId>,
    active_picker: Option<ActivePicker>,
    file_references: Vec<FileReference>,
    agent_catalog: Option<Arc<crate::agent::definitions::AgentCatalog>>,
    file_reference_search_generation: u64,
    active_file_reference_search_generation: Arc<AtomicU64>,
    file_reference_search_state: Arc<Mutex<FileReferenceSearchState>>,
    background_tx: BackgroundSender,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    spawn_file_reference_search: bool,
    startup_banner_inserted: bool,
    /// The question prompt, shared with its mounted component like the permission prompt.
    question_prompt: Shared<QuestionPrompt>,
    /// The question the prompt shows, and whether its reply is already on its way.
    question_shown: Option<(QuestionId, ItemState)>,
    /// How many new roots `observe_session` has applied.
    #[cfg(test)]
    observed_roots: usize,
}

struct ModelOpts<T = RealmTerminal> {
    agent: AgentStore,
    terminal: Option<T>,
    theme: UiTheme,
    selection_metadata: StartupSelectionMetadata,
    /// The time source of the model and its prompts; tests move it by hand.
    clock: Clock,
}

impl ModelOpts<RealmTerminal> {
    fn runtime(
        agent: AgentStore,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            agent,
            terminal: Some(RealmTerminal::new()?),
            theme,
            selection_metadata,
            clock: system_clock(),
        })
    }
}

/// A clock that never moves, so the first spinner frame and the cursor are stable in tests.
#[cfg(test)]
pub(crate) fn frozen_clock() -> Clock {
    let now = Instant::now();
    Arc::new(move || now)
}

#[cfg(test)]
impl<T> ModelOpts<T> {
    fn test(theme: UiTheme) -> Self {
        Self {
            // Tests attach the Agent's view on their first publish.
            agent: AgentStore::detached(),
            terminal: None,
            theme,
            selection_metadata: StartupSelectionMetadata::default(),
            clock: frozen_clock(),
        }
    }

    fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    fn with_terminal(mut self, terminal: T) -> Self {
        self.terminal = Some(terminal);
        self
    }

    fn with_command_sink(
        mut self,
        command_sink: crate::ui::store::agent::AgentCommandSink,
    ) -> Self {
        self.agent = self.agent.with_sink(command_sink);
        self
    }
}

impl Model<RealmTerminal> {
    pub fn new_with_io(
        agent: AgentStore,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Self::new(ModelOpts::runtime(agent, theme, selection_metadata)?)
    }
}

impl<T: MisoTerminal> Model<T> {
    /// Makes the run loop quit once `flag` is set, discarding any unsent draft.
    pub fn set_external_quit(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.external_quit = Some(flag);
    }

    pub fn set_agent_catalog(&mut self, catalog: Arc<crate::agent::definitions::AgentCatalog>) {
        self.agent_catalog = Some(catalog);
    }

    fn new(opts: ModelOpts<T>) -> io::Result<Self> {
        let theme_name = theme_name_for(&opts.theme, &opts.selection_metadata.current_theme);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let background_tx = BackgroundSender::new(background_tx);
        let active_file_reference_search_generation = Arc::new(AtomicU64::new(0));
        let file_reference_search_state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        let listener_cfg = Self::event_listener_config();
        let ui = Shared::<UiStore>::default();
        let mut model = Self {
            app: Self::app_with_composer(
                Composer::with_theme(opts.theme.clone()).with_clock(opts.clock.clone()),
                listener_cfg,
                ui.clone(),
            )
            .map_err(|err| io::Error::other(err.to_string()))?,
            terminal: opts.terminal,
            agent: Shared::new(opts.agent),
            ui,
            #[cfg(test)]
            publisher: None,
            latest_session: None,
            agents: Default::default(),
            permission_prompt: Shared::new(PermissionPrompt::new(
                opts.theme.clone(),
                opts.clock.clone(),
            )),
            prompt_calls: None,
            cursors: StepCursors::default(),
            checklist_rows: Shared::default(),
            agent_blocks: Shared::default(),
            inspector: Shared::default(),
            awaiting: None,
            history: ComposerHistory::new(),
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            handled_preparation: std::collections::HashMap::new(),
            handled_prompt_failures: std::collections::HashMap::new(),
            stream: Shared::default(),
            root_needs_tick: TickReprojectionMemo::default(),
            session_turn: Shared::default(),
            animation_start: (opts.clock)(),
            composer_line_count: 1,
            git: None,
            git_probe: Some(Arc::new(git_probe::probe) as GitProbeFn),
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            last_tick_frame: None,
            exit: ExitConfirmation::Disarmed,
            quit: false,
            external_quit: None,
            theme: opts.theme.clone(),
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            active_picker: None,
            file_references: Vec::new(),
            agent_catalog: None,
            file_reference_search_generation: 0,
            active_file_reference_search_generation,
            file_reference_search_state,
            background_tx,
            background_rx,
            spawn_file_reference_search: true,
            startup_banner_inserted: false,
            question_prompt: Shared::new(QuestionPrompt::new(
                opts.theme.clone(),
                opts.clock.clone(),
            )),
            question_shown: None,
            #[cfg(test)]
            observed_roots: 0,
        };
        model
            .mount_checklist()
            .and_then(|()| model.mount_inspector())
            .and_then(|()| model.mount_footer())
            .and_then(|()| model.mount_prompts())
            .map_err(|err| io::Error::other(err.to_string()))?;
        model.refresh_themed_components();
        model.read_terminal_size();
        Ok(model)
    }

    #[cfg(test)]
    fn new_test(opts: ModelOpts<T>) -> ApplicationResult<Self> {
        let test_publisher = TestPublisher::new();
        let theme_name = theme_name_for(&opts.theme, &opts.selection_metadata.current_theme);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let background_tx = BackgroundSender::new(background_tx);
        let active_file_reference_search_generation = Arc::new(AtomicU64::new(0));
        let file_reference_search_state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        let ui = Shared::<UiStore>::default();
        let mut model = Self {
            app: Self::app_with_composer(
                Composer::new().with_clock(opts.clock.clone()),
                EventListenerCfg::default(),
                ui.clone(),
            )?,
            terminal: opts.terminal,
            // The view is attached by the first `publish`, so a Model that never publishes
            // sees no Session.
            agent: Shared::new(opts.agent),
            ui,
            publisher: Some(test_publisher),
            latest_session: None,
            agents: Default::default(),
            permission_prompt: Shared::new(
                PermissionPrompt::new(opts.theme.clone(), opts.clock.clone()).without_dwell(),
            ),
            prompt_calls: None,
            cursors: StepCursors::default(),
            checklist_rows: Shared::default(),
            agent_blocks: Shared::default(),
            inspector: Shared::default(),
            awaiting: None,
            history: ComposerHistory::new(),
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            handled_preparation: std::collections::HashMap::new(),
            handled_prompt_failures: std::collections::HashMap::new(),
            stream: Shared::default(),
            root_needs_tick: TickReprojectionMemo::default(),
            session_turn: Shared::default(),
            animation_start: (opts.clock)(),
            composer_line_count: 1,
            git: None,
            git_probe: None,
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            last_tick_frame: None,
            exit: ExitConfirmation::Disarmed,
            quit: false,
            external_quit: None,
            theme: opts.theme.clone(),
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            active_picker: None,
            file_references: Vec::new(),
            agent_catalog: None,
            file_reference_search_generation: 0,
            active_file_reference_search_generation,
            file_reference_search_state,
            background_tx,
            background_rx,
            spawn_file_reference_search: false,
            startup_banner_inserted: false,
            question_prompt: Shared::new(
                QuestionPrompt::new(opts.theme.clone(), opts.clock.clone()).without_dwell(),
            ),
            question_shown: None,
            #[cfg(test)]
            observed_roots: 0,
        };
        model.mount_checklist()?;
        model.mount_inspector()?;
        model.mount_footer()?;
        model.mount_prompts()?;
        model.refresh_themed_components();
        model.read_terminal_size();
        Ok(model)
    }

    /// Mounts the Checklist, which holds handles to the stores it selects from.
    fn mount_checklist(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Checklist,
            Box::new(Checklist::new(
                self.agent.clone(),
                self.ui.clone(),
                self.checklist_rows.clone(),
                self.theme.clone(),
            )),
            Vec::new(),
        )
    }

    /// Mounts the Agent Inspector, which draws the view the Model hands props to.
    fn mount_inspector(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::AgentInspector,
            Box::new(AgentInspector::new(self.inspector.clone())),
            Vec::new(),
        )
    }

    /// Mounts the Activity Row, Status Bar and Mode Line, which hold handles to the stores they
    /// select from.
    fn mount_footer(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::ActivityRow,
            Box::new(ActivityRow::new(
                self.agent.clone(),
                self.ui.clone(),
                self.session_turn.clone(),
            )),
            Vec::new(),
        )?;
        self.app.mount(
            Id::Stream,
            Box::new(Stream::new(self.stream.clone(), self.theme.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::AgentBlocks,
            Box::new(AgentBlocks::new(
                self.agent.clone(),
                self.ui.clone(),
                self.agent_blocks.clone(),
                self.theme.clone(),
            )),
            Vec::new(),
        )?;
        self.app.mount(
            Id::StatusBar,
            Box::new(StatusBar::new(
                self.agent.clone(),
                self.ui.clone(),
                self.selection_metadata.current_model.clone(),
                self.theme.clone(),
            )),
            Vec::new(),
        )?;
        self.app.mount(
            Id::ModeLine,
            Box::new(ModeLine::new(
                self.agent.clone(),
                self.ui.clone(),
                self.selection_metadata.current_mode.clone(),
                self.theme.clone(),
            )),
            Vec::new(),
        )
    }

    /// Gives both prompts a real dwell; a test Model starts with none.
    #[cfg(test)]
    fn set_prompt_dwell(&mut self, dwell: std::time::Duration) {
        self.permission_prompt.borrow_mut().set_dwell(dwell);
        self.question_prompt.borrow_mut().set_dwell(dwell);
    }

    /// Mounts the two prompts. Each is the prompt on screen while it is shown: it draws itself
    /// and takes its keys.
    fn mount_prompts(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Approval,
            Box::new(ApprovalMount(self.permission_prompt.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::Question,
            Box::new(QuestionMount(self.question_prompt.clone())),
            Vec::new(),
        )
    }

    #[cfg(test)]
    fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(
            Composer::new(),
            EventListenerCfg::default(),
            Shared::default(),
        )
    }

    fn app_with_composer(
        composer: Composer,
        listener_cfg: EventListenerCfg<AppEvent>,
        ui: Shared<UiStore>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), vec![])?;
        app.mount(
            Id::GlobalEvents,
            Box::new(GlobalEvents::new(ui)),
            Self::global_event_subscriptions(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    fn global_event_subscriptions() -> Vec<Sub<Id, AppEvent>> {
        vec![
            Sub::new(EventClause::Tick, SubClause::Always),
            Sub::new(EventClause::WindowResize, SubClause::Always),
        ]
    }

    /// Terminal input and the frame Tick. Nothing else wakes the UI: the Agent's Session, its
    /// closing and the background channel are read at the start of each frame.
    fn event_listener_config() -> EventListenerCfg<AppEvent> {
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(FRAME_INTERVAL)
    }

    /// The loop takes one event per tick, so each key is routed after the effects of the one
    /// before it, with the keys re-derived in between.
    const POLL_STRATEGY: PollStrategy = PollStrategy::BlockCollectUpTo(1);

    /// The turn summary and whether a user turn is materializing, derived from the Agent Store's
    /// root and the UI Store's turn state.
    fn shown_turn(&self) -> ShownTurn {
        self.ui.borrow().select(|state| {
            shown_turn(
                &self.agent.borrow(),
                &state.turn,
                &mut self.session_turn.borrow_mut(),
            )
        })
    }

    /// The turn summary: what the Activity Row shows, less the Agent being gone.
    fn turn_summary(&self) -> TurnSummary {
        self.shown_turn().summary
    }

    fn dispatch_turn(&self, action: TurnAction) {
        self.ui.borrow_mut().dispatch(UiAction::Turn(action));
    }

    /// The UI writes a summary. It applies until the turn inputs change, so the last writer wins
    /// until the Session moves on.
    fn write_turn(&mut self, summary: TurnSummary) {
        let inputs = self.agent.borrow().select(TurnInputs::of);
        self.dispatch_turn(TurnAction::Override(TurnOverride { summary, inputs }));
    }

    /// Asks for a fresh Git Snapshot, once, when work ended: the summary shown went from active
    /// to settled, or the Session's own summary did while no interruption is held. The second
    /// covers work that ends under an error shown over it. The cursors are `last_shown` and
    /// `last_own`; an interruption was probed when it was shown, so the cancelled run draining
    /// afterwards probes nothing more.
    fn probe_when_work_ends(&mut self) {
        let ShownTurn { summary, own, .. } = self.shown_turn();
        let (last_shown, last_own, held) = self.ui.borrow().select(|state| {
            (
                state.turn.last_shown.clone(),
                state.turn.last_own.clone(),
                state.turn.hold.is_some(),
            )
        });
        if last_shown == summary && last_own == own {
            return;
        }
        let drained = held || last_shown == TurnSummary::Interrupted;
        let ended = last_shown.ends_work_when_replaced_by(&summary)
            || (!drained && last_own.ends_work_when_replaced_by(&own));
        self.dispatch_turn(TurnAction::Seen {
            shown: summary,
            own,
        });
        if ended {
            self.request_git_probe();
        }
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }

    #[cfg(test)]
    fn with_git_probe(mut self, probe: GitProbeFn) -> Self {
        self.git_probe = Some(probe);
        self
    }

    /// Ask for a fresh Git Snapshot. At most one probe runs; requests made while
    /// it runs collapse into a single rerun.
    fn request_git_probe(&mut self) {
        let Some(probe) = self.git_probe.clone() else {
            return;
        };
        if self.git_schedule.request() {
            self.spawn_git_probe(probe);
        }
    }

    fn spawn_git_probe(&self, probe: GitProbeFn) {
        let root = PathBuf::from(&self.selection_metadata.current_working_directory);
        let timeout = Duration::from_millis(self.selection_metadata.file_reference_git_timeout_ms);
        git_probe::spawn(probe, root, timeout, self.background_tx.clone());
    }

    fn git_probe_finished(&mut self, snapshot: Option<GitSnapshot>) {
        // A failed or timed-out probe keeps the last snapshot on screen.
        if let Some(snapshot) = snapshot {
            self.git = Some(snapshot);
        }
        if self.git_schedule.finished()
            && let Some(probe) = self.git_probe.clone()
        {
            self.spawn_git_probe(probe);
        }
    }

    fn disarm_exit(&mut self) {
        self.exit.disarm();
    }

    /// What the Activity Row needs from the Model, which still owns it.
    fn activity_facts(&self) -> ActivityFacts {
        ActivityFacts {
            disconnected: self.agent_disconnected,
            awaiting: self.awaiting.is_some(),
            tick: self.phase(),
        }
    }

    /// What the Status Bar and Mode Line need from the Model, which still owns it.
    fn footer_facts(&self) -> FooterFacts {
        FooterFacts {
            pending_model: self.pending_model.as_ref().map(ToString::to_string),
            git: self.git.clone(),
            exit_armed: self.exit.is_armed(self.now()),
        }
    }

    /// What the agent blocks need from the Model, which still owns launch order and delivery.
    fn agent_blocks_facts(&self) -> AgentBlocksFacts {
        self.agents.blocks_facts(self.phase())
    }

    /// Hands the Status Bar, Mode Line, Activity Row and agent blocks the Model-owned facts they
    /// select from.
    fn publish_footer_facts(&self) {
        let mut ui = self.ui.borrow_mut();
        ui.dispatch(UiAction::FooterChanged(self.footer_facts()));
        ui.dispatch(UiAction::ActivityChanged(self.activity_facts()));
        ui.dispatch(UiAction::AgentBlocksChanged(self.agent_blocks_facts()));
    }

    /// The Activity Row's props as the Row selects them.
    fn activity_row_props(&self) -> ActivityProps {
        activity_props(&self.agent, &self.ui, &self.session_turn)
    }

    fn activity(&self) -> Activity {
        self.activity_row_props().activity()
    }

    /// Whether the cancelled turn at `ordinal` is still unsettled: absent from the Session or still open.
    fn holds_interrupted(session: &Session, ordinal: usize) -> bool {
        session
            .turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
            .nth(ordinal)
            .is_none_or(|turn| Self::is_open(turn.status()))
    }

    fn is_open(status: TurnStatus) -> bool {
        matches!(
            status,
            TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
        )
    }

    /// The hold ordinal for a Ctrl-C: the open assistant turn, else the next one to start.
    fn hold_ordinal(&self) -> usize {
        let Some(session) = self.latest_session.as_ref() else {
            return 0;
        };
        let (mut count, mut open) = (0, None);
        for turn in session
            .turns()
            .iter()
            .filter_map(|turn| turn.as_assistant())
        {
            if Self::is_open(turn.status()) {
                open = Some(count);
            }
            count += 1;
        }
        open.unwrap_or(count)
    }

    fn composer_text(&self) -> String {
        self.app
            .state(&Id::Composer)
            .ok()
            .and_then(Composer::text_from_state)
            .unwrap_or_default()
    }

    fn clear_composer(&mut self) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_CLEAR));
        }
        self.composer_changed(1);
        self.sync_focus(true);
    }

    pub fn send_agent_command(&self, command: Command) -> bool {
        self.agent.borrow().send(command)
    }

    /// The steps of a frame before its draw, in order: the terminal size, the background results,
    /// then `observe_agent` (the published Session, whether the Agent is gone, then focus).
    /// Nothing wakes the UI for these; the frame Tick reads them. Events handled between frames
    /// see the previous frame's Session.
    fn begin_frame(&mut self) {
        self.read_terminal_size();
        self.drain_background_messages();
        self.observe_agent();
    }

    /// The frame steps that read the Agent. Whether it is gone is read before the Session is
    /// pinned: the closed flag and the Session version share one atomic, so a pin taken after
    /// seeing the close sees every publish made before it, and an outcome published just before
    /// the Agent closed still settles its submission. Acting on the earlier reading means a
    /// publish between the pin and the check cannot be failed by the close.
    fn observe_agent(&mut self) {
        let closed = self.agent.borrow().is_closed();
        self.observe_session();
        if closed {
            self.on_agent_closed();
        }
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    /// The Agent is gone: quit if nothing is left to send, else show the channel-closed error.
    /// Idempotent, so a later frame that sees the Agent still gone does nothing.
    fn on_agent_closed(&mut self) {
        if self.agent_disconnected || !self.agent.borrow().is_closed() {
            return;
        }
        self.agent_disconnected = true;
        self.finish_failed_submission();
        // Unlocks the shown question: a reply sent but never answered would stay locked.
        if let Some((id, _)) = self.question_shown {
            self.fail_question(id, AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
        }
        if (self.composer_text().is_empty()
            || crate::command::registry::is_quit(&self.composer_text()))
            && !self.question_active()
        {
            self.quit = true;
        } else {
            if !matches!(self.turn_summary(), TurnSummary::Error(_)) {
                self.write_turn(TurnSummary::Error(
                    AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into(),
                ));
            }
        }
    }

    /// Applies the published Session when it is new or changed. An unchanged Session (a frame with
    /// no publish) is ignored; otherwise each step acts only on the slice it reads when that slice
    /// moved (the pending-model reconcile also runs on every new root), so a publish that moves
    /// one slice repeats none of the others.
    /// The turn summary is not a step: it is derived (`store::turn`), and a summary the UI wrote
    /// (Ctrl-C) lapses when the turn inputs change.
    fn observe_session(&mut self) {
        self.agent.borrow_mut().pin_root();
        let Some(session) = self.agent.borrow().select(Session::clone) else {
            return;
        };
        if self
            .latest_session
            .as_ref()
            .is_some_and(|latest| latest.same(&session))
        {
            return;
        }
        #[cfg(test)]
        {
            self.observed_roots += 1;
        }
        self.latest_session = Some(session.clone());

        let mut picker_stale = false;
        picker_stale |= self.observe_new_session(&session);
        self.observe_todos(&session);
        picker_stale |= self.observe_agents(&session);
        self.observe_prompts(&session);
        if picker_stale {
            self.refresh_agent_picker();
        }

        self.settle_submission(&session);
        self.insert_restorations(&session);
        self.apply_prompt_failure_step(&session);
        self.observe_error(&session);
        self.release_hold(&session);
    }

    /// A new Session starts with no prompt, no children and no failure on show. Keyed by the
    /// Session id (`PartialEq`): it runs once when the id is replaced, never for a first Session.
    /// The stream section is keyed by the id itself and needs no reset; the Question drafts of
    /// the Sessions before it are forgotten. Returns whether the agent picker listed children
    /// that are gone.
    fn observe_new_session(&mut self, session: &Session) -> bool {
        if !self.cursors.new_session(session) {
            return false;
        }
        self.dispatch_turn(TurnAction::Notice(None));
        self.question_prompt
            .borrow_mut()
            .forget_other_sessions(session.id());
        let had_children = self.agents.has_children();
        self.agents.clear();
        self.dispatch_turn(TurnAction::Hold(None));
        self.set_prompt_focused(false);
        self.dispatch_prompts(PromptAction::Cleared);
        self.show_prompt(None);
        self.sync_focus(true);
        had_children
    }

    /// Collapses the checklist for a new Session or when the todos are cleared, and scrolls it
    /// to the top when they are replaced. The todos compare by value, so a version that leaves
    /// them as they were keeps the scroll.
    fn observe_todos(&mut self, session: &Session) {
        match self.cursors.checklist(session) {
            ChecklistMove::Collapse => self.collapse_checklist(),
            ChecklistMove::ResetScroll => self.checklist_command(CHECKLIST_CMD_RESET_SCROLL),
            ChecklistMove::Keep => {}
        }
    }

    /// Reads the children (launch order) and the results the root delivered. Returns whether the
    /// agent picker is stale.
    fn observe_agents(&mut self, session: &Session) -> bool {
        let moved = self.cursors.agents(session);
        let mut picker_stale = false;
        if moved.children {
            picker_stale |= self.agents.sync(session.live().children());
        }
        if moved.delivery {
            picker_stale |= self.agents.record_delivered_results(session);
        }
        picker_stale
    }

    /// Takes the waiting sessions into the prompt queue when the turns or the children changed,
    /// and shows the head unless it is the one already shown.
    fn observe_prompts(&mut self, session: &Session) {
        if self.cursors.prompts(session) {
            self.refresh_prompts();
        }
    }

    /// Settles the awaited submission once its outcome is published. Consuming
    /// `awaiting` is the cursor, so a frame that sees the outcome again does nothing.
    fn settle_submission(&mut self, session: &Session) {
        if self.cursors.submission(session) {
            self.apply_submission(session);
        }
    }

    /// Puts the restored user turns in the Composer. It runs after settlement, because
    /// `flush_restorations` waits while a submission is awaited. Each turn is inserted once
    /// (`inserted_restorations`).
    fn insert_restorations(&mut self, session: &Session) {
        if self.cursors.restorations(session) {
            self.buffer_restorations(session);
        }
    }

    /// Offers a prompt again for each decision or reply the Agent did not apply. The
    /// handled failure pointers are the cursor.
    fn apply_prompt_failure_step(&mut self, session: &Session) {
        if self.cursors.prompt_failures(session) {
            self.apply_session_prompt_failures(session);
        }
    }

    /// Shows new preparation failures, and drops the pending model when the Agent
    /// reports a new error: a rejected model switch leaves the old model in force. The error
    /// itself is shown by the derived turn summary. `handled_error` is the cursor.
    fn observe_error(&mut self, session: &Session) {
        let preparation_moved = self.cursors.preparation(session);
        let inputs_moved = self.cursors.error_inputs(session);
        // A deliberate level-triggered reconcile: it is cheap, and it also settles a switch to the
        // model already in force, which changes no Session slice.
        if self.pending_model.as_ref() == Some(&session.settings().model) {
            self.pending_model = None;
        }
        let reported = preparation_moved && self.report_preparation_failures_of(session);
        let Some(error) = session.live().error() else {
            return;
        };
        if reported {
            // The Agent's error is shown over a failure reported in the same publish.
            self.write_turn(TurnSummary::Error(error.to_string()));
        }
        if !(reported || inputs_moved) {
            return;
        }
        let handled = self
            .ui
            .borrow()
            .select(|state| state.turn.handled_error.clone());
        if !handled
            .as_ref()
            .is_some_and(|handled| Arc::ptr_eq(handled, error))
        {
            self.dispatch_turn(TurnAction::ErrorHandled(Arc::clone(error)));
            self.pending_model = None;
        }
    }

    /// Releases the Interrupted hold once the turn inputs have changed and the cancelled
    /// turn has settled or the Session no longer says work is active. The Agent keeps draining
    /// the cancelled stream and a delta it publishes derives an active turn, which must not bring
    /// the spinner back. Release is permanent: a later open turn at the same ordinal shows the
    /// spinner.
    fn release_hold(&mut self, session: &Session) {
        if !self.cursors.hold_inputs(session) {
            return;
        }
        let Some(ordinal) = self.ui.borrow().select(|state| state.turn.hold) else {
            return;
        };
        if !(Self::holds_interrupted(session, ordinal)
            && SessionTurn::of(session).summary.is_active())
        {
            self.dispatch_turn(TurnAction::Hold(None));
        }
    }

    /// Buffers the restored user turns not yet inserted, then puts them in the composer. They are
    /// keyed by turn id, so a skipped or repeated version neither loses nor duplicates them.
    fn buffer_restorations(&mut self, session: &Session) {
        let session_id = session.id();
        let fresh: Vec<RestoredUserTurn> = session
            .pending_restorations()
            .iter()
            .filter(|turn| {
                !self
                    .inserted_restorations
                    .contains(&(session_id, turn.turn_id))
                    && !self.buffered_restorations.iter().any(|(id, buffered)| {
                        *id == session_id
                            && buffered.iter().any(|other| other.turn_id == turn.turn_id)
                    })
            })
            .cloned()
            .collect();
        if !fresh.is_empty() {
            self.buffered_restorations.push((session_id, fresh));
            self.flush_restorations();
        }
    }

    /// Shows the preparation failures of the root and of each child that are new. Each batch has
    /// its own epoch, so an identical batch after a resubmit is shown again and a skipped version
    /// loses nothing. A child's batches are read from its nested Session. Returns whether any was
    /// shown.
    fn report_preparation_failures_of(&mut self, session: &Session) -> bool {
        let mut reported = false;
        for owner in
            std::iter::once(session).chain(session.live().children().iter().map(|(_, child)| child))
        {
            let live = owner.live();
            let failures = live.preparation_failures();
            if !failures.is_empty()
                && self.handled_preparation.get(&owner.id()) != Some(&live.preparation_epoch())
            {
                self.handled_preparation
                    .insert(owner.id(), live.preparation_epoch());
                let failures: Vec<_> = failures.iter().cloned().collect();
                self.report_preparation_failures(&failures);
                reported = true;
            }
        }
        reported
    }

    /// The root's refusal of a child's approval and the child's own rejection can name the same
    /// prompt; the root's entry is the one acted on.
    fn apply_session_prompt_failures(&mut self, session: &Session) {
        let live = session.live();
        let mut failures = std::collections::HashMap::new();
        for (key, failure) in live.prompt_failures().iter().chain(
            live.children()
                .iter()
                .flat_map(|(_, child)| child.live().prompt_failures().iter()),
        ) {
            failures.entry(*key).or_insert(failure);
        }
        self.apply_prompt_failures(&failures);
    }

    /// Settles the submission the UI is waiting on once its outcome is published.
    fn apply_submission(&mut self, session: &Session) {
        if let Some(outcome) = session.live().submission()
            && self.is_awaiting(outcome.id)
        {
            match &outcome.result {
                Ok(accepted) => self.finish_accepted_submission(accepted.clone()),
                Err(error) => {
                    self.finish_failed_submission();
                    self.show_failure(error.to_string());
                }
            }
        }
    }

    /// Offers a prompt again for each decision or reply the Agent did not apply. An entry is acted
    /// on once, when its pointer differs from the one handled, so frames that see the same entry
    /// again, or skip versions, neither repeat nor lose it.
    fn apply_prompt_failures(
        &mut self,
        failures: &std::collections::HashMap<crate::agent::types::PromptKey, &Arc<PromptFailure>>,
    ) {
        self.handled_prompt_failures
            .retain(|key, _| failures.contains_key(key));
        for (key, failure) in failures {
            if self
                .handled_prompt_failures
                .get(key)
                .is_some_and(|handled| Arc::ptr_eq(handled, failure))
            {
                continue;
            }
            self.handled_prompt_failures
                .insert(*key, Arc::clone(failure));
            match &***failure {
                PromptFailure::Decision(reason) => {
                    self.decision_rejected(key.tool_item_id, *reason)
                }
                PromptFailure::Question(error) => self.fail_question(
                    QuestionId {
                        session_id: key.session_id,
                        tool_item_id: key.tool_item_id,
                    },
                    &error.to_string(),
                ),
            }
        }
    }

    /// Shows why a user turn's context could not be prepared.
    fn report_preparation_failures(
        &mut self,
        failures: &[crate::agent::protocol::PreparationFailure],
    ) {
        if failures.is_empty() {
            return;
        }
        self.show_failure(
            failures
                .iter()
                .map(|failure| {
                    format!(
                        "{}: {}",
                        failure.token,
                        match failure.reason {
                            FileReferenceFailureReason::UnknownSkill => "unknown skill",
                            FileReferenceFailureReason::InvalidSkill => "invalid skill package",
                            FileReferenceFailureReason::SkillInvocationDisabled =>
                                "skill invocation disabled",
                            FileReferenceFailureReason::SkillLoadFailed => "skill load failed",
                            FileReferenceFailureReason::InvalidPath => "invalid path",
                            FileReferenceFailureReason::OutsideWorkspace => "outside workspace",
                            FileReferenceFailureReason::MissingFile => "file not found",
                            FileReferenceFailureReason::NotAFile => "not a file",
                            FileReferenceFailureReason::InvalidUtf8 => "not UTF-8 text",
                            FileReferenceFailureReason::TooLarge => "file too large",
                            FileReferenceFailureReason::ReadFailed => "read failed",
                            FileReferenceFailureReason::CallLimitExceeded =>
                                "too many context requests",
                            FileReferenceFailureReason::AggregateLimitExceeded =>
                                "combined context output too large",
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
    }

    /// Shows a failure message and keeps it on show across Session versions until the next submit.
    fn show_failure(&mut self, message: String) {
        self.dispatch_turn(TurnAction::Notice(Some(message.clone())));
        self.write_turn(TurnSummary::Error(message));
    }

    /// The post-observe phase: prepares everything `view()` reads. Each frame runs it after
    /// `begin_frame` and before the draw. While an Agent Inspector is open the
    /// root transcript is left alone.
    pub(crate) fn sync(&mut self) {
        self.publish_screen_facts();
        self.publish_prompt_rows();
        if matches!(self.screen().base, Base::Inspector(_)) {
            self.sync_inspector();
            return;
        }
        self.sync_transcript();
        self.sync_views();
    }

    /// Hands the Agent Inspector its props for the terminal's size.
    fn sync_inspector(&mut self) {
        let width = self.terminal_width();
        if let Some(props) = self
            .agents
            .inspector_props(width, self.phase(), &self.theme)
        {
            self.inspector.borrow_mut().apply_props(props);
        }
    }

    /// Hands every root view its props, so the draw only reads them.
    fn sync_views(&mut self) {
        self.publish_footer_facts();
    }

    /// Prepares the views and draws once. A component's draw clamps its own state, so what it
    /// shows needs no second draw.
    fn draw_frame(&mut self) -> io::Result<()> {
        self.begin_frame();
        self.sync();
        self.view()
    }

    /// Plans the Stream Section and commits newly stable lines to scrollback. Each frame runs it
    /// once, after `begin_frame` and before `view()`. It is memoised on what shapes the plan, so
    /// repeating it replans nothing, and it runs outside `observe_session` because the width, the
    /// inspector and the animation phase change without a publish.
    fn sync_transcript(&mut self) {
        let Some(session) = self.latest_session.as_ref() else {
            return;
        };
        // Events can arrive between Esc and the next draw. Restore the root
        // screen before any newly stable lines enter native scrollback.
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.set_inspection(false)
        {
            tracing::warn!(%error, "failed to leave agent inspector");
            return;
        }
        let inputs = SyncInputs {
            session,
            theme: &self.theme,
            width: self.terminal_width(),
            thinking_tick: if *self.root_needs_tick.get(
                SessionTurns::of(session),
                SessionTurns::need_tick_reprojection,
            ) {
                self.phase()
            } else {
                0
            },
        };
        let terminal = self.terminal.as_mut();
        self.stream
            .borrow_mut()
            .sync(&inputs, |lines| match terminal {
                Some(terminal) => terminal.insert_history(lines),
                None => Ok(()),
            });
    }

    /// Handles one message, then re-derives who has the keys, so the next event is routed to
    /// whoever has them now.
    pub fn update(&mut self, msg: UiMsg) {
        self.handle(msg);
        // A summary the event wrote (Ctrl-C) ends work now, whatever the next publish says.
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    fn handle(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::InspectKey(key) => self.inspect_key(key),
            UiMsg::ToggleTodos => {
                if !self.prompt_active()
                    && self.active_picker.is_none()
                    && self
                        .latest_session
                        .as_ref()
                        .is_some_and(|session| !session.todos().is_empty())
                {
                    self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
                    // A toggle starts at the top even if no draw comes between two toggles.
                    self.checklist_command(CHECKLIST_CMD_RESET_SCROLL);
                }
            }
            UiMsg::PageTodos(down) => {
                // The Checklist pages only while expanded and once it has been drawn.
                if !self.prompt_active() && self.active_picker.is_none() {
                    self.checklist_command(if down {
                        CHECKLIST_CMD_PAGE_DOWN
                    } else {
                        CHECKLIST_CMD_PAGE_UP
                    });
                }
            }
            UiMsg::QuestionReply(response) => self.reply_to_question(response),
            UiMsg::SubmitComposer(text) => self.submit_composer(text),
            UiMsg::Decide(id, decision) => self.decide(id, decision),
            UiMsg::PromptTypeThrough(key) => self.type_through_prompt(key),
            UiMsg::FocusPrompt => self.toggle_prompt_focus(),
            UiMsg::PermissionsAdd(rule) => {
                self.agent
                    .borrow_mut()
                    .dispatch(Command::AddSessionShellRules(vec![rule]));
            }
            UiMsg::PermissionsRemove(rule) => {
                self.agent
                    .borrow_mut()
                    .dispatch(Command::RemoveSessionShellRule(rule));
            }
            UiMsg::PermissionsClose => self.close_permissions(),
            UiMsg::Tick => self.tick(),
            UiMsg::GitProbeFinished(snapshot) => self.git_probe_finished(snapshot),
            UiMsg::ComposerChanged(line_count) => self.composer_changed(line_count),
            UiMsg::OpenPicker(kind) => self.open_picker(kind),
            UiMsg::HistoryOlder => self.history_older(),
            UiMsg::HistoryNewer { agents_shortcut } => self.history_newer(agents_shortcut),
            UiMsg::PickerAppend(ch) => self.picker_append(ch),
            UiMsg::PickerBackspace => self.picker_backspace(),
            UiMsg::FilePickerAppend { ch, line_count } => {
                self.composer_changed(line_count);
                self.picker_append(ch);
            }
            UiMsg::FilePickerPaste { text, line_count } => {
                self.composer_changed(line_count);
                self.file_picker_paste(text);
            }
            UiMsg::FilePickerBackspace {
                line_count,
                trigger_removed,
                query_changed,
            } => {
                self.composer_changed(line_count);
                if trigger_removed {
                    self.close_picker();
                } else if query_changed {
                    self.picker_backspace();
                }
            }
            UiMsg::FileReferenceSearchFinished { generation, files } => {
                self.finish_file_reference_search(generation, files);
            }
            UiMsg::PickerMoveNext => self.picker_move_next(),
            UiMsg::PickerMovePrevious => self.picker_move_previous(),
            UiMsg::PickerSelect => self.picker_select(),
            UiMsg::PickerClose => self.close_picker(),
            UiMsg::CycleMode => self.cycle_mode(),
            UiMsg::Interrupt(source) => self.interrupt(source),
            #[cfg(test)]
            UiMsg::Quit => self.quit = true,
        }
    }

    /// A decision the agent did not apply leaves its call as it was. Only that call is offered
    /// again, and only if a snapshot still lists it as waiting; the user is told why either way.
    fn decision_rejected(&mut self, id: crate::agent::types::ItemId, reason: DecisionRejection) {
        self.dispatch_prompts(PromptAction::Rejected(id));
        self.refresh_prompts();
        let message = match reason {
            DecisionRejection::AlreadyDecided => {
                "that call was already decided and can no longer be changed"
            }
            DecisionRejection::NotWaiting => "that call is no longer waiting for a decision",
            DecisionRejection::RulesRefused => {
                "the rules for this call could not be added: the decision was not applied"
            }
        };
        self.show_failure(message.to_owned());
    }

    /// The Screen for the published Session and the UI Store.
    fn screen(&self) -> Screen {
        self.ui
            .borrow()
            .select(|ui| screen(self.latest_session.as_ref(), ui))
    }

    fn set_prompt_focused(&mut self, focused: bool) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::PromptFocused(focused));
    }

    /// Hands the UI Store the Model-owned facts the Screen is derived from.
    fn publish_screen_facts(&mut self) {
        let inspecting = if self.agents.is_inspecting() {
            self.agents
                .inspector_props(0, 0, &self.theme)
                .and_then(|props| props.child)
                .map(|child| child.id())
        } else {
            None
        };
        let kind = if self.question_active() {
            Some(PromptKind::Question)
        } else if self.approval_active() {
            Some(PromptKind::Approval)
        } else {
            None
        };
        let permissions_open = self.permissions_open();
        let mut ui = self.ui.borrow_mut();
        ui.dispatch(UiAction::PermissionsOpen(permissions_open));
        ui.dispatch(UiAction::Inspecting(inspecting));
        ui.dispatch(UiAction::PromptShown(kind));
    }

    /// Hands the UI Store the rows the prompt on screen wants at the terminal's width. Wrapping
    /// a prompt's body is the costly part of the Screen, so it runs once a frame, here in `sync`
    /// before the draw; deriving the keys between frames needs only the prompt's kind.
    fn publish_prompt_rows(&mut self) {
        if !self.prompt_active() {
            return;
        }
        let rows = self.prompt_desired_height(self.terminal_width());
        self.ui.borrow_mut().dispatch(UiAction::PromptRows(rows));
    }

    /// Derives who has the keys and gives them the keyboard if they do not have it already. The
    /// one place the keyboard moves. `reassert` gives it again even then: rewriting the
    /// Composer's text rebuilds its input and drops its focus, and the caller just did that.
    fn sync_focus(&mut self, reassert: bool) {
        self.publish_screen_facts();
        let target = match self.screen().keys {
            Keys::Prompt(PromptKind::Question) => Id::Question,
            Keys::Prompt(PromptKind::Approval) => Id::Approval,
            Keys::Permissions => Id::Permissions,
            Keys::Inspector => Id::AgentInspector,
            Keys::Composer => Id::Composer,
        };
        if reassert || self.app.focus() != Some(&target) {
            let _ = self.app.active(&target);
        }
        self.permission_prompt
            .borrow_mut()
            .set_focused(target == Id::Approval);
        self.question_prompt
            .borrow_mut()
            .set_focused(target == Id::Question);
    }

    fn question_active(&self) -> bool {
        self.question_shown.is_some()
    }

    /// Whether a permission prompt or a question is on screen.
    fn prompt_active(&self) -> bool {
        self.approval_active() || self.question_active()
    }

    /// Whether a frame has drawn the prompt on screen since it took the keyboard.
    fn prompt_drawn(&self) -> bool {
        if self.question_active() {
            self.question_prompt.borrow().is_drawn()
        } else {
            self.permission_prompt.borrow().is_drawn()
        }
    }

    /// Offers question `id` again with `error`, keeping what the user answered.
    fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.dispatch_prompts(PromptAction::Rejected(id.tool_item_id));
        self.question_prompt.borrow_mut().fail(&id, error);
        if self.question_shown.is_none_or(|(shown, _)| shown != id) {
            self.show_failure(format!("the answer was not applied: {error}"));
        }
        self.refresh_prompts();
    }

    /// Hides the question without an answer going to the agent, when none ever can.
    fn dismiss_question(&mut self) {
        self.show_prompt(None);
        let applied = self.applied_prompt_now();
        self.dispatch_prompts(PromptAction::Applied(applied));
    }

    fn reply_to_question(&mut self, response: QuestionResponse) {
        if self.question_shown != Some((response.id, ItemState::Open)) {
            return;
        }
        let id = response.id;
        let declined = matches!(
            response.reply,
            crate::agent::question::QuestionReply::Declined {}
        );
        if self.agent_disconnected && declined {
            self.dismiss_question();
            return;
        }
        if self.send_agent_command(Command::QuestionResponse(response)) {
            self.dispatch_prompts(PromptAction::Sent(id.tool_item_id));
            self.refresh_prompts();
        } else {
            self.fail_question(id, AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
            if declined {
                self.write_turn(TurnSummary::Error(
                    AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into(),
                ));
                self.dismiss_question();
            }
        }
    }

    fn set_composer_locked(&mut self, locked: bool) {
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(COMPOSER_LOCKED_ATTR),
            AttrValue::Flag(locked),
        );
    }

    fn is_awaiting(&self, submission_id: uuid::Uuid) -> bool {
        self.awaiting
            .as_ref()
            .is_some_and(|awaiting| awaiting.id == submission_id)
    }

    /// Ends the wait and unlocks the Composer.
    fn take_awaiting(&mut self) -> Option<AwaitingSubmission> {
        let awaiting = self.awaiting.take()?;
        self.set_composer_locked(false);
        Some(awaiting)
    }

    fn finish_failed_submission(&mut self) {
        self.take_awaiting();
        self.flush_restorations();
    }

    fn finish_accepted_submission(&mut self, accepted: AcceptedSubmission) {
        let Some(awaiting) = self.take_awaiting() else {
            return;
        };
        if let SubmissionSource::Composer { draft } = &awaiting.source {
            self.history.record(draft);
            if self.composer_text() == *draft {
                self.clear_composer();
            }
        }
        match accepted {
            AcceptedSubmission::UserTurn => {}
            AcceptedSubmission::Builtin(Builtin::OpenPicker(UiPicker::Providers(entries))) => {
                if !self.prompt_active() {
                    self.open_provider_picker(entries);
                }
            }
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)) => {
                // A Question or Approval that arrived while the built-in was in
                // flight owns the keys; a picker opened now would hide it.
                if !self.prompt_active() {
                    self.open_picker(picker.into());
                }
            }
            AcceptedSubmission::Builtin(Builtin::OpenPermissions) => {
                if !self.prompt_active() {
                    self.open_permissions();
                }
            }
            // The fresh Session's snapshot already reset the status.
            AcceptedSubmission::Builtin(Builtin::NewSession) => {}
            // The Agent answers `/provider` with a picker or a failure, never this.
            AcceptedSubmission::Builtin(Builtin::ChooseProvider) => {}
            AcceptedSubmission::Builtin(Builtin::Exit) => self.quit = true,
        }
        self.flush_restorations();
    }

    // review-decision: restorations that arrive while Composer History is browsing are joined to the shown entry and the stashed draft is dropped — this only happens on Esc during a stream with queued steering turns. Reconsider if restorations can arrive outside that path.
    fn flush_restorations(&mut self) {
        if self.awaiting.is_some() {
            return;
        }
        let batches = std::mem::take(&mut self.buffered_restorations);
        let mut text = Vec::new();
        let mut newly_inserted = Vec::new();
        for (session_id, turns) in &batches {
            for turn in turns {
                if self
                    .inserted_restorations
                    .insert((*session_id, turn.turn_id))
                {
                    newly_inserted.push((*session_id, turn.turn_id));
                    text.extend(turn.items.iter().cloned());
                }
            }
        }
        if !text.is_empty() {
            let draft = self.composer_text();
            if !draft.is_empty() {
                text.push(draft);
            }
            if !self.replace_composer(&text.join("\n\n"), CursorPlacement::End) {
                for key in newly_inserted {
                    self.inserted_restorations.remove(&key);
                }
                self.buffered_restorations = batches;
                return;
            }
        }
        for (session_id, turns) in batches {
            self.agent
                .borrow_mut()
                .dispatch(Command::AcknowledgeRestoration {
                    session_id,
                    turn_ids: turns.iter().map(|turn| turn.turn_id).collect(),
                });
        }
    }

    /// History keys only apply to a free Composer: not while a submission is
    /// awaited, an approval or question owns the keys, or a picker is open.
    fn history_keys_enabled(&self) -> bool {
        self.awaiting.is_none() && !self.prompt_active() && self.active_picker.is_none()
    }

    fn history_older(&mut self) {
        if !self.history_keys_enabled() {
            return;
        }
        if let Some(entry) = self.history.older(self.composer_text()) {
            self.show_history_text(&entry);
        }
    }

    fn history_newer(&mut self, agents_shortcut: bool) {
        if !self.history_keys_enabled() {
            return;
        }
        match self.history.newer(&self.composer_text()) {
            Some(text) => self.show_history_text(&text),
            None if agents_shortcut && self.composer_text().is_empty() => {
                self.open_picker(PickerKind::Agents);
            }
            None => {}
        }
    }

    /// Puts a recalled entry or the restored draft in the Composer, cursor at the end.
    fn show_history_text(&mut self, text: &str) {
        self.replace_composer(text, CursorPlacement::End);
    }

    fn submit_composer(&mut self, text: String) {
        let source = SubmissionSource::Composer {
            draft: text.clone(),
        };
        self.submit(text, source);
    }

    /// Sends `text` to the Agent unchanged and locks the Composer until the
    /// matching result arrives.
    fn submit(&mut self, text: String, source: SubmissionSource) {
        if self.awaiting.is_some() {
            return;
        }

        if self.prompt_active() {
            return;
        }
        self.disarm_exit();
        // A new submission supersedes an earlier interruption or error.
        if matches!(self.activity(), Activity::Interrupted | Activity::Error) {
            self.dispatch_turn(TurnAction::Hold(None));
            self.write_turn(TurnSummary::Idle);
        }
        // Without an Agent to answer, `/quit` is the one built-in the UI can honour.
        if self.agent_disconnected && crate::command::registry::is_quit(&text) {
            self.quit = true;
            return;
        }
        let submission_id = uuid::Uuid::new_v4();
        // The Agent owns what the text means and whether it is acceptable
        // (blank, oversized, blocked Skill); the UI sends it unchanged.
        if self
            .agent
            .borrow_mut()
            .dispatch(Command::SubmitComposer {
                submission_id,
                text: text.clone(),
            })
            .error
            .is_some()
        {
            if crate::command::registry::is_quit(&text) {
                self.quit = true;
            }
            return;
        }
        self.close_picker();
        self.awaiting = Some(AwaitingSubmission {
            id: submission_id,
            source,
        });
        self.dispatch_turn(TurnAction::Notice(None));
        self.set_composer_locked(true);
    }

    /// Derives what is waiting on the user from the latest root and child snapshots and shows
    /// the first prompt, unless it is the one already shown.
    fn refresh_prompts(&mut self) {
        let waiting = self
            .latest_session
            .as_ref()
            .map(|root| {
                waiting_sessions(root, root.live().children().iter().map(|(_, child)| child))
            })
            .unwrap_or_default();
        self.dispatch_prompts(PromptAction::Observed(waiting));
        let applied = self.applied_prompt_now();
        if self.ui.borrow().select(|ui| ui.applied_prompt == applied) {
            return;
        }
        let head = applied.head.clone();
        self.dispatch_prompts(PromptAction::Applied(applied));

        // A session shows its calls first, and a question only once none of its calls remain.
        let shown = head.and_then(|head| {
            if !head.calls.is_empty() {
                return Some(Shown::Calls(head.owner, head.calls));
            }
            let open = head
                .questions
                .iter()
                .find(|(_, state)| *state == ItemState::Open);
            let (question, state) = open.or(head.questions.first())?;
            Some(Shown::Question(question.clone(), *state))
        });
        self.show_prompt(shown);
    }

    fn dispatch_prompts(&mut self, action: PromptAction) {
        self.ui.borrow_mut().dispatch(UiAction::Prompts(action));
    }

    /// The prompt head and the number of waiting sessions the chip counts, as the queue has them.
    fn applied_prompt_now(&self) -> AppliedPrompt {
        self.ui.borrow().select(|ui| AppliedPrompt {
            head: ui.prompts.head(),
            waiting: ui.prompts.sessions_waiting(),
        })
    }

    /// Shows the head's prompt, or hides whatever is shown when nothing waits.
    fn show_prompt(&mut self, next: Option<Shown>) {
        let was_active = self.prompt_active();
        let Some(next) = next else {
            self.prompt_calls = None;
            self.question_shown = None;
            if was_active {
                self.set_prompt_focused(false);
                self.sync_focus(true);
            }
            return;
        };
        if !was_active {
            // The prompt only takes the keyboard from an idle composer or the stream, never from
            // the Permissions page or the inspector, never from a draft in progress and never
            // from an open picker, so what the user is typing or choosing is not answered by
            // accident.
            let focused = self.screen().keys == Keys::Composer
                && self.composer_text().is_empty()
                && self.active_picker.is_none();
            self.set_prompt_focused(focused);
        }
        match next {
            Shown::Calls(owner, calls) => {
                // A new permission prompt resets the checklist to its compact view so the prompt
                // has room; a question leaves it as it is.
                if !self.approval_active() {
                    self.collapse_checklist();
                }
                let (Owner::Root(id) | Owner::Child(id)) = owner;
                let name = self.agents.session_label(id).unwrap_or("Session");
                let label = format!("{name} ({id})");
                let waiting = self.ui.borrow().select(|ui| ui.prompts.sessions_waiting());
                self.permission_prompt
                    .borrow_mut()
                    .set_calls(&label, waiting, &calls);
                self.question_shown = None;
                self.prompt_calls = Some((owner, calls));
            }
            Shown::Question(question, state) => {
                self.question_prompt
                    .borrow_mut()
                    .set_question(&question, state);
                self.prompt_calls = None;
                self.question_shown = Some((question.id, state));
            }
        }
        self.sync_focus(true);
    }

    /// Rows the prompt on screen wants at `width`.
    fn prompt_desired_height(&self, width: u16) -> u16 {
        if self.question_active() {
            self.question_prompt.borrow().desired_height(width)
        } else {
            self.permission_prompt.borrow().desired_height(width)
        }
    }

    /// Whether a permission prompt is on screen: some call of the head session waits or has a
    /// decision on its way.
    fn approval_active(&self) -> bool {
        self.prompt_calls.is_some()
    }

    /// Sends the user's decision for a call of the prompt on screen. The agent applies it at
    /// once, so the call is marked sent until a snapshot reflects it.
    fn decide(&mut self, id: crate::agent::types::ItemId, decision: Decision) {
        let Some((owner, calls)) = &self.prompt_calls else {
            return;
        };
        let waiting = calls
            .iter()
            .any(|(call, state)| call.tool_item_id == id && *state == ItemState::Open);
        if !waiting {
            return;
        }
        let command = Self::scoped_to(
            *owner,
            Command::ToolApproval {
                tool_item_id: id,
                decision,
            },
        );
        if self.agent.borrow_mut().dispatch(command).sent {
            self.dispatch_prompts(PromptAction::Sent(id));
            self.refresh_prompts();
        }
    }

    /// Wraps `command` so it reaches the loop of the session that owns the prompt.
    fn scoped_to(owner: Owner, command: Command) -> Command {
        let (Owner::Root(session_id) | Owner::Child(session_id)) = owner;
        Command::SessionCommand {
            session_id,
            command: Box::new(command),
        }
    }

    /// A key the prompt does not bind is meant for the composer: hand over the keyboard and type
    /// it there, so nothing typed afterwards can answer the prompt.
    fn type_through_prompt(&mut self, key: tuirealm::event::KeyEvent) {
        // Over the Permissions page or the inspector the composer is not on screen, and handing
        // the key to what is would turn it into a command there.
        if self.screen().base != Base::Root {
            return;
        }
        self.set_prompt_focus(false);
        self.forward_key_to_focus(key);
    }

    /// Delivers `key` to the component that has the keyboard now, as input routing would have.
    fn forward_key_to_focus(&mut self, key: tuirealm::event::KeyEvent) {
        let Some(id) = self.app.focus().copied() else {
            return;
        };
        let msg = self
            .app
            .get_component_mut(&id)
            .and_then(|component| component.on(&tuirealm::event::Event::Keyboard(key)));
        if let Some(msg) = msg {
            self.update(msg);
        }
    }

    /// Ctrl-O: the prompt takes the keyboard if it does not have it, and gives it back if it does.
    fn toggle_prompt_focus(&mut self) {
        if !self.prompt_active() {
            return;
        }
        self.set_prompt_focus(!self.screen().prompt_has_keys());
    }

    fn set_prompt_focus(&mut self, focused: bool) {
        if focused && self.active_picker.is_some() {
            self.close_picker();
        }
        self.set_prompt_focused(focused);
        self.sync_focus(true);
    }

    /// The panel is open while its component is mounted.
    fn permissions_open(&self) -> bool {
        self.app.mounted(&Id::Permissions)
    }

    /// The startup Default and Config rules and paths, formatted once when the panel opens so the
    /// per-frame selector only clones `Arc`s.
    fn permissions_sources(&self) -> Arc<PermissionsSources> {
        let overview = &self.selection_metadata.permissions;
        Arc::new(PermissionsSources {
            defaults: overview.defaults.clone(),
            config: overview.config.clone(),
            config_path: overview.config_path.display().to_string(),
            read_roots: overview
                .read_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
        })
    }

    fn open_permissions(&mut self) {
        if self.permissions_open() || self.awaiting.is_some() {
            return;
        }
        self.close_picker();
        let panel = PermissionsPanel::new(
            self.agent.clone(),
            self.permissions_sources(),
            self.theme.clone(),
        );
        if let Err(error) = self.app.mount(Id::Permissions, Box::new(panel), Vec::new()) {
            self.write_turn(TurnSummary::Error(error.to_string()));
            return;
        }
        self.sync_focus(true);
    }

    fn close_permissions(&mut self) {
        if self.app.umount(&Id::Permissions).is_err() {
            return;
        }
        self.sync_focus(true);
    }

    fn inspect_key(&mut self, key: tuirealm::event::KeyEvent) {
        if is_focus_prompt_key(&key) {
            self.toggle_prompt_focus();
            return;
        }
        match self.agents.inspect_key(key) {
            InspectAction::None => {}
            InspectAction::Close => {}
            InspectAction::Cancel(session_id) => {
                self.agent.borrow_mut().dispatch(Command::SessionCommand {
                    session_id,
                    command: Box::new(Command::Cancel),
                });
            }
        }
    }

    /// Sends the Agent Inspector a command; it is mounted for the Model's whole life.
    fn inspector_command(&mut self, cmd: &'static str) {
        if let Some(inspector) = self.app.get_component_mut(&Id::AgentInspector) {
            let _ = inspector.perform(Cmd::Custom(cmd));
        }
    }

    fn view_inspector(&mut self) -> io::Result<()> {
        use ratatui::widgets::Paragraph;
        let prompt_active = self.prompt_active();
        let question_active = self.question_active();
        let prompt_id = if question_active {
            Id::Question
        } else {
            Id::Approval
        };
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        let height = self.ui.borrow().select(terminal_size).1;
        let app = &mut self.app;
        let permission = self.permission_prompt.clone();
        let question = self.question_prompt.clone();
        terminal.draw_with_height(height, |frame| {
            let area = frame.area();
            app.view(&Id::AgentInspector, frame, area);
            if area.height > 1 {
                frame.render_widget(
                    Paragraph::new("↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent"),
                    Rect::new(area.x, area.bottom() - 1, area.width, 1),
                );
            }
            if prompt_active {
                let wanted = if question_active {
                    question.borrow().desired_height(area.width)
                } else {
                    permission.borrow().desired_height(area.width)
                };
                let rows = wanted.min(area.height / 2);
                let at = Rect::new(area.x, area.bottom().saturating_sub(rows), area.width, rows);
                app.view(&prompt_id, frame, at);
            }
        })
    }

    fn refresh_agent_picker(&mut self) {
        if !self
            .picker()
            .is_some_and(|p| p.kind() == PickerKind::Agents)
        {
            return;
        }
        let items = self.agents.picker_items();
        if let Some(picker) = self.picker_mut().filter(|p| p.kind() == PickerKind::Agents) {
            picker.replace_items(items);
        }
    }

    fn picker(&self) -> Option<&PickerState> {
        self.active_picker.as_ref().map(ActivePicker::state)
    }

    /// A Modal hides the Composer, so nothing looks ready for typing while
    /// the Modal owns the keys.
    fn modal_open(&self) -> bool {
        self.active_picker
            .as_ref()
            .is_some_and(ActivePicker::is_modal)
    }

    fn picker_mut(&mut self) -> Option<&mut PickerState> {
        self.active_picker.as_mut().map(ActivePicker::state_mut)
    }

    /// Writes the Composer text and cursor on the user's behalf. Callers that are not
    /// previewing go through `replace_composer`. False if the component rejected it.
    fn write_composer(&mut self, text: &str, placement: CursorPlacement) -> bool {
        let cursor = placement.offset(text);
        let written = self
            .app
            .attr(
                &Id::Composer,
                Attribute::Custom(COMPOSER_SET_TEXT_CURSOR_ATTR),
                AttrValue::Payload(PropPayload::Pair((
                    PropValue::Str(text.to_string()),
                    PropValue::Usize(cursor),
                ))),
            )
            .is_ok();
        self.composer_line_count = text.split('\n').count().max(1);
        written
    }

    /// Replaces the Composer text and keeps everything derived from it (argument hint,
    /// Composer History, exit prompt, layout) in step. The only writer outside previews.
    fn replace_composer(&mut self, text: &str, placement: CursorPlacement) -> bool {
        let written = self.write_composer(text, placement);
        self.composer_changed(self.composer_line_count);
        written
    }

    /// Shows the slash picker's current browsing state in the Composer.
    fn show_command_preview(&mut self, preview: CommandPreview) {
        let Some(ActivePicker::Commands(command)) = self.active_picker.as_mut() else {
            return;
        };
        command.preview = preview;
        let (text, cursor) = command.preview_text();
        self.write_composer(&text, CursorPlacement::AfterToken(cursor));
    }

    fn commit_command_picker(&mut self) {
        let Some(ActivePicker::Commands(command)) = self.active_picker.take() else {
            return;
        };
        match command.choice() {
            CommandChoice::Insert(token) => {
                let (text, cursor) = CommandPicker::compose(&token, &command.draft);
                self.finish_close_picker();
                self.replace_composer(&text, CursorPlacement::AfterToken(cursor));
            }
            CommandChoice::RunBuiltin(text) => {
                // The user's own draft stays in the Composer; only the
                // built-in goes to the Agent.
                self.finish_close_picker();
                self.replace_composer(&command.draft, CursorPlacement::Start);
                self.submit(text, SubmissionSource::Picker);
            }
        }
    }

    fn open_picker(&mut self, kind: PickerKind) {
        if self.awaiting.is_some() {
            return;
        }
        // Keys batched behind the one that gave the prompt the keyboard still reach the composer;
        // a picker opened by them would sit under a prompt that answers its keys.
        if self.screen().prompt_has_keys() {
            return;
        }
        // An empty Agents picker is never useful, whether reached via the composer's
        // Down arrow or the /agents slash command.
        if kind == PickerKind::Agents && !self.agents.has_children() {
            return;
        }
        // The Provider Picker needs the Agent's entries; `open_provider_picker` opens it.
        if kind == PickerKind::Providers {
            return;
        }
        tracing::debug!(
            target: "miso::file_reference",
            kind = ?kind,
            generation = self.file_reference_search_generation,
            "[DEBUG-file-ref] open picker requested"
        );
        let mut command_builtins = std::collections::HashSet::new();
        let items = match kind {
            PickerKind::Commands => {
                let catalog = crate::ui::realm::slash::catalog::command_catalog(
                    &self.selection_metadata.skills,
                );
                command_builtins = catalog.builtins;
                catalog.items
            }
            PickerKind::Help | PickerKind::Providers => Vec::new(),
            PickerKind::Agents => self.agents.picker_items(),
            PickerKind::Files => {
                self.start_file_reference_search();
                let mut items = self.file_picker_items("");
                items.push(Self::file_picker_loading_item());
                items
            }
            PickerKind::Models => model_catalog(
                self.current_provider()
                    .map_or(&self.selection_metadata.provider_profile, |p| p.as_str()),
                &self.current_model_name(),
            ),
            PickerKind::Modes => mode_catalog(&self.selection_metadata.modes, self.current_mode()),
            PickerKind::Themes => theme_catalog(self.current_theme_name()),
        };

        let state = PickerState::new(kind, items);
        self.active_picker = Some(match kind {
            PickerKind::Commands => ActivePicker::Commands(CommandPicker {
                state,
                draft: self.composer_text(),
                preview: CommandPreview::Query,
                builtins: command_builtins,
            }),
            PickerKind::Files => ActivePicker::References(state),
            PickerKind::Help
            | PickerKind::Providers
            | PickerKind::Agents
            | PickerKind::Models
            | PickerKind::Modes
            | PickerKind::Themes => ActivePicker::Modal(state),
        });
        tracing::debug!(
            target: "miso::file_reference",
            kind = ?kind,
            visible_count = self.picker()
                .map(|picker| picker.visible_items().len())
                .unwrap_or_default(),
            "[DEBUG-file-ref] picker opened"
        );
        self.set_composer_picker_active(kind);
        self.show_command_preview(CommandPreview::Query);
    }

    fn file_picker_items(&self, query: &str) -> Vec<PickerItem> {
        let catalog = self.agent_catalog.as_deref();
        let mut ranked = catalog
            .into_iter()
            .flat_map(|catalog| catalog.definitions())
            .filter(|agent| {
                !query.starts_with("./")
                    && agent.name.to_lowercase().contains(&query.to_lowercase())
            })
            .map(|agent| {
                let mut item = PickerItem::new(&agent.name, &agent.name, "agent");
                item.agent_badge = Some((agent.name.clone(), agent.color));
                item
            })
            .collect::<Vec<_>>();
        ranked.extend(
            rank_file_references(
                &self.file_references,
                query.strip_prefix("./").unwrap_or(query),
            )
            .into_iter()
            .map(|file| {
                let value = if crate::agent::file_reference::is_agent_reference(&file.path, catalog)
                {
                    format!("./{}", file.path)
                } else {
                    file.path.clone()
                };
                PickerItem::new(value, file.path, "file")
            }),
        );
        tracing::debug!(
            target: "miso::file_reference",
            discovered_count = self.file_references.len(),
            ranked_count = ranked.len(),
            "[DEBUG-file-ref] built file picker items"
        );
        ranked
    }

    fn file_picker_loading_item() -> PickerItem {
        PickerItem::new("", "scanning files", "")
    }

    fn start_file_reference_search(&mut self) {
        self.file_reference_search_generation =
            self.file_reference_search_generation.wrapping_add(1);
        self.active_file_reference_search_generation
            .store(self.file_reference_search_generation, Ordering::Release);
        self.file_references.clear();
        tracing::debug!(
            target: "miso::file_reference",
            generation = self.file_reference_search_generation,
            spawn_file_reference_search = self.spawn_file_reference_search,
            "[DEBUG-file-ref] start file reference search"
        );
        if !self.spawn_file_reference_search {
            return;
        }
        let generation = self.file_reference_search_generation;
        let root = PathBuf::from(&self.selection_metadata.current_working_directory);
        let git_timeout =
            Duration::from_millis(self.selection_metadata.file_reference_git_timeout_ms);
        let should_spawn = self
            .file_reference_search_state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .enqueue(generation, root);

        if !should_spawn {
            return;
        }

        let tx = self.background_tx.clone();
        let active_generation = self.active_file_reference_search_generation.clone();
        let search_state = self.file_reference_search_state.clone();

        std::thread::spawn(move || {
            let _worker = FileReferenceSearchWorker {
                state: search_state.clone(),
            };
            loop {
                let Some((generation, root)) = search_state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take_or_stop()
                else {
                    break;
                };
                tracing::debug!(
                    target: "miso::file_reference",
                    generation,
                    "[DEBUG-file-ref] background scan thread started"
                );
                let files = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    discover_file_references_with_git_timeout_until(
                        &root,
                        FileReferenceSearchOptions::default(),
                        git_timeout,
                        || active_generation.load(Ordering::Acquire) != generation,
                    )
                }));
                let Ok(files) = files else {
                    tracing::error!(
                        target: "miso::file_reference",
                        generation,
                        "file reference scan panicked"
                    );
                    continue;
                };
                if active_generation.load(Ordering::Acquire) == generation {
                    tracing::debug!(
                        target: "miso::file_reference",
                        generation,
                        file_count = files.len(),
                        "[DEBUG-file-ref] background scan thread finished"
                    );
                    tx.send(UiMsg::FileReferenceSearchFinished { generation, files });
                }
            }
        });
    }

    fn finish_file_reference_search(&mut self, generation: u64, files: Vec<FileReference>) {
        let current_generation = self.file_reference_search_generation;
        let picker_kind = self.picker().map(PickerState::kind);
        tracing::debug!(
            target: "miso::file_reference",
            generation,
            current_generation,
            picker_kind = ?picker_kind,
            file_count = files.len(),
            "[DEBUG-file-ref] search completion received"
        );
        if generation != self.file_reference_search_generation
            || !self
                .picker()
                .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            tracing::debug!(
                target: "miso::file_reference",
                generation,
                current_generation = self.file_reference_search_generation,
                picker_kind = ?self.picker().map(PickerState::kind),
                "[DEBUG-file-ref] search completion ignored"
            );
            return;
        }

        self.file_references = files;
        let query = self
            .picker()
            .map(|picker| picker.query().to_string())
            .unwrap_or_default();
        self.refresh_file_picker(query);
    }

    fn refresh_file_picker(&mut self, query: String) {
        tracing::debug!(
            target: "miso::file_reference",
            discovered_count = self.file_references.len(),
            "[DEBUG-file-ref] refresh file picker start"
        );
        let items = self.file_picker_items(&query);
        let mut picker = PickerState::new(PickerKind::Files, items);
        for ch in query.chars() {
            picker.append_query(ch);
        }
        tracing::debug!(
            target: "miso::file_reference",
            visible_count = picker.visible_items().len(),
            "[DEBUG-file-ref] refresh file picker complete"
        );
        self.active_picker = Some(ActivePicker::References(picker));
    }

    /// Dismisses the picker. A slash picker puts the original draft back.
    fn close_picker(&mut self) {
        if let Some(ActivePicker::Commands(command)) = &self.active_picker {
            let draft = command.draft.clone();
            self.replace_composer(&draft, CursorPlacement::Start);
        }
        self.finish_close_picker();
    }

    fn finish_close_picker(&mut self) {
        if self
            .picker()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            self.active_file_reference_search_generation
                .store(0, Ordering::Release);
        }
        self.active_picker = None;
        self.set_composer_picker_inactive();
        self.sync_focus(true);
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_RESET_CURSOR));
        }
    }

    fn picker_append(&mut self, ch: char) {
        if self
            .picker()
            .is_some_and(|picker| picker.kind() == PickerKind::Help)
        {
            // Help has nothing to select or filter, so its keys only dismiss it.
            if matches!(ch, 'q' | '?') {
                self.close_picker();
            }
            return;
        }
        if ch == ' '
            && self
                .picker()
                .is_some_and(|p| p.kind() == PickerKind::Agents)
        {
            let id = self
                .picker()
                .and_then(|p| p.selected_item())
                .and_then(|item| item.value.parse::<uuid::Uuid>().ok());
            if let Some(id) = id
                && self.agents.toggle_hidden(id)
            {
                self.refresh_agent_picker();
            }
            return;
        }
        if self
            .picker()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            let mut query = self
                .picker()
                .map(|picker| picker.query().to_string())
                .unwrap_or_default();
            query.push(ch);
            tracing::debug!(
                target: "miso::file_reference",
                "[DEBUG-file-ref] file picker append"
            );
            self.refresh_file_picker(query);
            return;
        }

        if let Some(picker) = self.picker_mut() {
            picker.append_query(ch);
        }
        self.show_command_preview(CommandPreview::Query);
    }

    fn picker_backspace(&mut self) {
        if let Some(ActivePicker::Commands(command)) = &self.active_picker
            && command.state.query().is_empty()
        {
            // Backspacing past the `/` cancels like Escape and restores the draft.
            self.close_picker();
            return;
        }
        if self
            .picker()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            let mut query = self
                .picker()
                .map(|picker| picker.query().to_string())
                .unwrap_or_default();
            query.pop();
            tracing::debug!(
                target: "miso::file_reference",
                "[DEBUG-file-ref] file picker backspace"
            );
            self.refresh_file_picker(query);
            return;
        }

        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.pop_query();
        }
        self.show_command_preview(CommandPreview::Query);
    }

    fn file_picker_paste(&mut self, text: String) {
        let Some(picker) = self
            .picker()
            .filter(|picker| picker.kind() == PickerKind::Files)
        else {
            return;
        };
        let mut query = picker.query().to_string();
        query.push_str(&text);
        self.refresh_file_picker(query);
    }

    fn picker_move_next(&mut self) {
        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_next();
        }
        self.show_command_preview(CommandPreview::Selection);
    }

    fn picker_move_previous(&mut self) {
        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_previous();
        }
        self.show_command_preview(CommandPreview::Selection);
    }

    fn picker_select(&mut self) {
        if self.awaiting.is_some() {
            return;
        }
        if matches!(self.active_picker, Some(ActivePicker::ProviderPicker(_))) {
            self.provider_switch_select();
            return;
        }
        let kind = self.picker().map(PickerState::kind);
        let selected = self
            .picker()
            .and_then(|picker| picker.selected_item())
            .cloned();

        match (kind, selected) {
            (Some(PickerKind::Agents), item) => {
                self.close_picker();
                if let Some(id) = item.and_then(|i| i.value.parse().ok()) {
                    self.agents.open_inspector(id);
                    self.inspector_command(INSPECTOR_CMD_RESET_SCROLL);
                }
            }
            (Some(PickerKind::Commands), _) => self.commit_command_picker(),
            (Some(PickerKind::Models), Some(item)) => {
                if let Ok(model) = item.value.parse() {
                    self.set_model(model);
                }
            }
            (Some(PickerKind::Modes), Some(item)) => {
                let mode = item.value;
                if self
                    .agent
                    .borrow_mut()
                    .dispatch(Command::SetMode(mode))
                    .sent
                {
                    self.close_picker();
                }
            }
            (Some(PickerKind::Themes), Some(item)) => {
                self.apply_theme(&item.value);
                self.close_picker();
            }
            (Some(PickerKind::Help | PickerKind::Providers), _) => self.close_picker(),
            (Some(PickerKind::Files), Some(item)) if !item.value.is_empty() => {
                self.insert_file_reference_selection(&item.value);
                self.close_picker();
            }
            (Some(PickerKind::Files), Some(_)) => self.close_picker(),
            (Some(PickerKind::Files), None) => self.close_picker(),
            (Some(PickerKind::Models), None)
            | (Some(PickerKind::Modes), None)
            | (Some(PickerKind::Themes), None)
            | (None, _) => {}
        }
    }

    /// Opens the Provider Picker on the Agent's list of providers.
    fn open_provider_picker(&mut self, entries: Vec<ProviderEntry>) {
        let items = entries
            .iter()
            .map(|entry| {
                let description = match &entry.status {
                    CredentialStatus::Available => "Credential available".to_string(),
                    CredentialStatus::Missing { hint } => format!("No credential: {hint}"),
                };
                PickerItem::new(
                    entry.provider.as_str(),
                    entry.provider.as_str(),
                    description,
                )
                .current(entry.current)
            })
            .collect();
        let state = PickerState::new(PickerKind::Providers, items);
        self.active_picker = Some(ActivePicker::ProviderPicker(
            ProviderPicker::ChooseProvider { state, entries },
        ));
        self.set_composer_picker_active(PickerKind::Providers);
    }

    /// Enter in the `/provider` chain: a provider opens its models, a model is sent.
    fn provider_switch_select(&mut self) {
        let Some(item) = self.picker().and_then(PickerState::selected_item).cloned() else {
            return;
        };
        let Some(ActivePicker::ProviderPicker(step)) = self.active_picker.take() else {
            return;
        };
        match step {
            ProviderPicker::ChooseProvider { state, entries } => {
                let Some(entry) = entries
                    .iter()
                    .find(|entry| entry.provider.as_str() == item.value)
                else {
                    self.active_picker = Some(ActivePicker::ProviderPicker(
                        ProviderPicker::ChooseProvider { state, entries },
                    ));
                    return;
                };
                match &entry.status {
                    CredentialStatus::Missing { hint } => {
                        self.write_turn(TurnSummary::Error(format!(
                            "{} has no credential: {hint}",
                            entry.provider
                        )));
                        self.finish_close_picker();
                    }
                    CredentialStatus::Available => {
                        let provider = entry.provider;
                        // Another provider's current model is not in this catalog.
                        let active = if self.current_provider() == Some(provider) {
                            self.current_model_name()
                        } else {
                            String::new()
                        };
                        let state = PickerState::new(
                            PickerKind::Models,
                            model_catalog(provider.as_str(), &active),
                        );
                        self.active_picker =
                            Some(ActivePicker::ProviderPicker(ProviderPicker::ChooseModel {
                                state,
                                provider,
                            }));
                    }
                }
            }
            ProviderPicker::ChooseModel { state, provider } => {
                let model_id = item.value.parse::<ModelId>();
                self.active_picker =
                    Some(ActivePicker::ProviderPicker(ProviderPicker::ChooseModel {
                        state,
                        provider,
                    }));
                if let Ok(model_id) = model_id {
                    self.set_model(model_id);
                }
            }
        }
    }

    /// Sends `SetModel` and closes the picker. A same-provider pick shows at once; a
    /// cross-provider one waits for the Agent's snapshot, so the Status Bar never
    /// names a model the Agent has not switched to.
    fn set_model(&mut self, model_id: ModelId) {
        let same_provider = self.current_provider() == Some(model_id.provider());
        if self
            .agent
            .borrow_mut()
            .dispatch(Command::SetModel(model_id.clone()))
            .sent
        {
            // Selecting the model in force publishes nothing, so no change would clear it, unless
            // an earlier pick is still in flight: that one will publish first, so keep showing
            // this pick until its own snapshot arrives.
            let in_flight = self.pending_model.is_some();
            self.pending_model = (same_provider
                && (in_flight || !self.is_current_model(&model_id)))
            .then_some(model_id);
            self.close_picker();
        }
    }

    fn insert_file_reference_selection(&mut self, path: &str) {
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
            AttrValue::String(path.to_string()),
        );
        self.composer_line_count = self
            .app
            .state(&Id::Composer)
            .ok()
            .and_then(Composer::line_count_from_state)
            .unwrap_or(self.composer_line_count);
    }

    fn cycle_mode(&mut self) {
        if self.active_picker.is_some() || self.selection_metadata.modes.is_empty() {
            return;
        }

        let current_index = self
            .selection_metadata
            .modes
            .iter()
            .position(|mode| mode.id == self.current_mode());
        let next_index =
            current_index.map_or(0, |index| (index + 1) % self.selection_metadata.modes.len());
        let next_mode = self.selection_metadata.modes[next_index].id.clone();

        self.agent
            .borrow_mut()
            .dispatch(Command::SetMode(next_mode));
    }

    fn set_composer_picker_active(&mut self, kind: PickerKind) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let command = if kind == PickerKind::Files {
                COMPOSER_CMD_FILE_PICKER_ACTIVE
            } else {
                COMPOSER_CMD_PICKER_ACTIVE
            };
            let _ = composer.perform(Cmd::Custom(command));
        }
    }

    fn set_composer_picker_inactive(&mut self) {
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_INACTIVE));
        }
    }

    /// The mounted Component with this `id`, as its concrete type.
    fn component_mut<C: 'static>(&mut self, id: Id) -> Option<&mut C> {
        self.app
            .get_component_mut(&id)
            .and_then(|component| component.as_any_mut().downcast_mut::<C>())
    }

    fn refresh_themed_components(&mut self) {
        let theme_name = self.current_theme_name().to_string();
        self.permission_prompt
            .borrow_mut()
            .set_theme(self.theme.clone());
        self.question_prompt
            .borrow_mut()
            .set_theme(self.theme.clone());
        let theme = self.theme.clone();
        if let Some(checklist) = self.component_mut::<Checklist>(Id::Checklist) {
            checklist.set_theme(theme.clone());
        }
        if let Some(panel) = self.component_mut::<PermissionsPanel>(Id::Permissions) {
            panel.set_theme(theme.clone());
        }
        if let Some(stream) = self.component_mut::<Stream>(Id::Stream) {
            stream.set_theme(theme.clone());
        }
        if let Some(blocks) = self.component_mut::<AgentBlocks>(Id::AgentBlocks) {
            blocks.set_theme(theme.clone());
        }
        if let Some(status_bar) = self.component_mut::<StatusBar>(Id::StatusBar) {
            status_bar.set_theme(theme.clone());
        }
        if let Some(mode_line) = self.component_mut::<ModeLine>(Id::ModeLine) {
            mode_line.set_theme(theme);
        }
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(COMPOSER_THEME_ATTR),
            AttrValue::String(theme_name),
        );
    }

    fn apply_theme(&mut self, theme_name: &str) {
        self.theme = crate::ui::theme::resolve(theme_name);
        self.theme_name = canonical_theme_name(theme_name).to_string();
        self.refresh_themed_components();
    }

    /// The provider of the snapshot's model; the profile only before the first snapshot.
    fn current_provider(&self) -> Option<ProviderKind> {
        match &self.latest_session {
            Some(session) => Some(session.settings().model.provider()),
            None => ProviderKind::parse(&self.selection_metadata.provider_profile).ok(),
        }
    }

    fn is_current_model(&self, model: &ModelId) -> bool {
        self.latest_session
            .as_ref()
            .is_some_and(|session| &session.settings().model == model)
    }

    /// The mode in force: the Session's once published, the startup mode before that.
    fn current_mode(&self) -> &str {
        self.latest_session
            .as_ref()
            .map(|session| session.live().mode())
            .filter(|mode| !mode.is_empty())
            .unwrap_or(&self.selection_metadata.current_mode)
    }

    fn current_model_name(&self) -> String {
        if let Some(model) = &self.pending_model {
            return StartupSelectionMetadata::picker_model_name(model);
        }

        self.latest_session
            .as_ref()
            .map(|session| StartupSelectionMetadata::picker_model_name(&session.settings().model))
            .unwrap_or_else(|| self.selection_metadata.current_model.clone())
    }

    fn current_theme_name(&self) -> &str {
        &self.theme_name
    }

    /// The frame Tick only expires the exit window; the animation reads the clock itself.
    fn tick(&mut self) {
        self.exit.expire(self.now());
    }

    /// The one animation phase: whole `PHASE_PERIOD`s of clock time since the model started. The
    /// spinner frame, the inspector title pulse and the thinking title all read it, so a frame
    /// that falls in the same period as the last one changes none of them.
    fn phase(&self) -> usize {
        let elapsed = self.now().saturating_duration_since(self.animation_start);
        (elapsed.as_millis() / PHASE_PERIOD.as_millis()) as usize
    }

    fn composer_changed(&mut self, line_count: usize) {
        let text = self.composer_text();
        let skills = &self.selection_metadata.skills;
        let hint = match crate::command::registry::skill_named_by(&text, skills) {
            crate::command::registry::SkillLookup::Invocable { name, .. } => skills
                .get(name)
                .and_then(|skill| skill.metadata().argument_hint.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(crate::ui::realm::components::composer::COMPOSER_ARGUMENT_HINT_ATTR),
            AttrValue::String(hint),
        );
        self.history.reconcile(&self.composer_text());
        self.disarm_exit();
        self.composer_line_count = line_count.max(1);
    }

    fn interrupt(&mut self, source: InterruptSource) {
        // An interrupt that comes from the composer is the composer's own: it never denies or
        // cancels through a prompt the user has not taken the keyboard for.
        let prompt_has_keyboard = self.screen().prompt_has_keys();
        if self.prompt_active() && !prompt_has_keyboard {
            if !self.composer_text().is_empty() {
                self.clear_composer();
                self.disarm_exit();
            }
            return;
        }
        // A prompt that has the keyboard but was never drawn did not get this key on purpose: it
        // meant what the composer's interrupt means, so it neither denies nor declines anything.
        let prompt_decides = prompt_has_keyboard && self.prompt_drawn();
        // Every call of a child is already decided and its decisions are on their way: a
        // repeated Esc must neither send them again nor fall through and cancel the root's turn.
        if prompt_decides
            && let Some(head) = self.ui.borrow().select(|ui| ui.prompts.head())
            && matches!(head.owner, Owner::Child(_))
            && head.has_sent()
            && !head
                .calls
                .iter()
                .any(|(_, state)| *state == ItemState::Open)
        {
            return;
        }
        if prompt_decides && let Some((owner, calls)) = self.prompt_calls.clone() {
            match owner {
                Owner::Root(_) => {
                    self.agent
                        .borrow_mut()
                        .dispatch(Self::scoped_to(owner, Command::Cancel));
                    return;
                }
                // A child's prompt: deny every waiting call rather than cancelling the child;
                // each denial settles its call at once. Stopping a child remains available only
                // from its own inspector (Ctrl-C there).
                Owner::Child(_) => {
                    for (call, state) in calls {
                        if state == ItemState::Open {
                            self.decide(call.tool_item_id, Decision::Deny { note: None });
                        }
                    }
                    return;
                }
            }
        }
        let has_active_work = self.awaiting.is_some()
            || self.latest_session.as_ref().is_some_and(|session| {
                matches!(
                    SessionTurn::of(session).summary,
                    TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
                )
            })
            || matches!(
                self.turn_summary(),
                TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
            );
        if has_active_work && !self.agent_disconnected {
            if self
                .agent
                .borrow_mut()
                .dispatch(Command::Cancel)
                .error
                .is_some()
            {
                return;
            }
            self.dispatch_turn(TurnAction::Hold(Some(self.hold_ordinal())));
            self.write_turn(TurnSummary::Interrupted);
            self.disarm_exit();
        } else if !self.composer_text().is_empty() {
            self.clear_composer();
            self.disarm_exit();
        } else if source == InterruptSource::CtrlC && !self.prompt_active() {
            // While a prompt is on screen Ctrl-C belongs to the prompt or the composer
            // (see the early returns above), so the exit confirmation is not armed here.
            let now = self.now();
            if self.exit.is_armed(now) {
                self.quit = true;
            } else {
                self.exit.arm(now);
            }
        }
    }

    pub fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
        for msg in messages {
            self.update(msg);
        }
    }

    fn drain_background_messages(&mut self) -> usize {
        let mut drained = 0;
        while let Ok(msg) = self.background_rx.try_recv() {
            self.update(msg);
            drained += 1;
        }
        drained
    }

    pub fn run(&mut self) -> io::Result<()> {
        let result = self.run_loop();
        let restore_result = self.restore_terminal();

        match (result, restore_result) {
            (Err(err), Err(restore_err)) => {
                tracing::error!(error = %restore_err, "terminal restore failed after run loop error");
                Err(err)
            }
            (Err(err), Ok(())) => Err(err),
            (Ok(()), Err(err)) => Err(err),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn run_loop(&mut self) -> io::Result<()> {
        self.insert_startup_banner_once();
        self.request_git_probe();
        self.draw_frame()?;

        while !self.quit {
            if self
                .external_quit
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                self.quit = true;
                break;
            }
            let messages = self
                .app
                .tick(Self::POLL_STRATEGY)
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.frame_or_wake(messages)?;
        }

        Ok(())
    }

    /// One event's messages: apply them, and draw only if one is the frame Tick. Every event
    /// queued before the Tick is handled first, so a burst costs one draw, not one per event.
    ///
    /// The listener sends a Tick every `FRAME_INTERVAL` whether or not the last was consumed, so
    /// frames slower than that leave Ticks queued, interleaved with keys. A Tick that comes less
    /// than half an interval after the last Tick's frame finished is merged into that frame: a
    /// backlog then drains at dispatch speed and the keys queued in it are handled promptly.
    fn frame_or_wake(&mut self, messages: Vec<UiMsg>) -> io::Result<()> {
        let frame = messages.contains(&UiMsg::Tick) && self.tick_frame_due();
        self.process_realm_messages(messages);
        if frame {
            self.draw_frame()?;
            // Read after the draw, so the Ticks that queued while it ran are merged into it.
            self.last_tick_frame = Some(self.now());
        }
        Ok(())
    }

    /// Whether a frame Tick draws: the first always does, later ones once half a frame interval
    /// has passed since the last Tick's frame.
    fn tick_frame_due(&self) -> bool {
        self.last_tick_frame
            .is_none_or(|last| self.now().saturating_duration_since(last) >= FRAME_INTERVAL / 2)
    }

    fn insert_startup_banner_once(&mut self) {
        if self.startup_banner_inserted {
            return;
        }

        let Some(terminal) = self.terminal.as_mut() else {
            self.startup_banner_inserted = true;
            return;
        };

        let lines = Self::startup_banner_lines(&self.selection_metadata);
        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to insert startup banner into terminal history");
        }

        self.startup_banner_inserted = true;
    }

    fn startup_banner_lines(
        metadata: &StartupSelectionMetadata,
    ) -> Vec<ratatui::text::Line<'static>> {
        const BANNER_ART: [&str; 6] = [
            "███╗   ███╗██╗███████╗ ██████╗",
            "████╗ ████║██║██╔════╝██╔═══██╗",
            "██╔████╔██║██║███████╗██║   ██║",
            "██║╚██╔╝██║██║╚════██║██║   ██║",
            "██║ ╚═╝ ██║██║███████║╚██████╔╝",
            "╚═╝     ╚═╝╚═╝╚══════╝ ╚═════╝",
        ];
        let details = [
            format!("version: {}", env!("CARGO_PKG_VERSION")),
            format!("provider: {}", metadata.provider_profile),
            format!("model: {}", metadata.current_model),
            format!("cwd: {}", metadata.current_working_directory),
            format!("theme: {}", metadata.current_theme),
            String::new(),
        ];

        let mut lines = BANNER_ART
            .into_iter()
            .zip(details)
            .map(|(art, detail)| {
                let text = if detail.is_empty() {
                    format!("{art:<31}  │")
                } else {
                    format!("{art:<31}  │  {detail}")
                };
                ratatui::text::Line::from(text)
            })
            .collect::<Vec<_>>();
        lines.push(ratatui::text::Line::from(UNSANDBOXED_WARNING));
        lines.extend(metadata.skills.diagnostics().iter().map(|diagnostic| {
            ratatui::text::Line::from(
                SafeText::from_raw(&format!(
                    "Skill {}: {}",
                    diagnostic.path.display(),
                    diagnostic.message
                ))
                .as_str()
                .to_string(),
            )
        }));
        lines.insert(0, ratatui::text::Line::default());
        lines.push(ratatui::text::Line::default());
        lines
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        self.agents.close_inspector();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_inspection(false)?;
        }
        self.flush_stable_uncommitted_lines();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.restore()?;
        }

        Ok(())
    }

    fn flush_stable_uncommitted_lines(&mut self) {
        let Some(session) = &self.latest_session else {
            return;
        };

        let rendered = render_session_lines_with_style_and_tick(
            session,
            &self.theme,
            self.terminal_width(),
            self.phase(),
        );
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        self.stream
            .borrow_mut()
            .flush_stable(session.id(), &rendered, |lines| {
                terminal.insert_history(lines)
            });
    }

    /// Draws one frame from the props `sync` handed over; it changes nothing on the Model, only a component's own state (a clamped scroll).
    pub fn view(&mut self) -> io::Result<()> {
        let screen = self.screen();
        let inspecting = matches!(screen.base, Base::Inspector(_));
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_inspection(inspecting)?;
        }
        if inspecting {
            return self.view_inspector();
        }
        let question_active = screen
            .prompt
            .is_some_and(|band| band.kind == PromptKind::Question);
        let prompt_active = screen.prompt.is_some();
        let prompt_id = if question_active {
            Id::Question
        } else {
            Id::Approval
        };
        let prompt_rows_wanted = screen.prompt.map_or(0, |band| band.rows);
        let prompt_rows = prompt_rows_wanted.min(PROMPT_MAX_HEIGHT);
        let modal = self.modal_open();
        let theme = self.theme.clone();
        if self.terminal.is_none() {
            return Ok(());
        }

        let (terminal_width, terminal_height) = self.ui.borrow().select(terminal_size);
        let metrics = self.todo_layout_metrics(
            terminal_width,
            terminal_height,
            self.stream.borrow().live_line_count(),
        );
        let permissions_open = screen.base == Base::Permissions;
        // A permission prompt squeezed below a usable height cannot show the command it asks
        // about, so it takes the whole frame and the command can be read. A question only
        // needs its first line, so it stays in its band. While the composer keeps the keyboard
        // the composer stays on screen, so keys never land in a widget the user cannot see.
        let prompt_fills_frame = screen.prompt_fills_frame(metrics.prompt_height, PROMPT_MIN_ROWS);
        let viewport_height = if permissions_open || prompt_fills_frame {
            terminal_height
        } else {
            metrics.viewport_height
        };

        // Field borrows, so the open picker is read in place beside the mutable app and terminal.
        let picker = self.active_picker.as_ref().map(ActivePicker::state);
        let app = &mut self.app;
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        terminal.draw_with_height(viewport_height, |frame| {
            if prompt_fills_frame {
                app.view(&prompt_id, frame, frame.area());
                return;
            }
            if permissions_open {
                let area = frame.area();
                let rows = prompt_rows.min(area.height / 2);
                let page = Rect::new(area.x, area.y, area.width, area.height - rows);
                let bottom = Rect::new(area.x, area.bottom() - rows, area.width, rows);
                app.view(&Id::Permissions, frame, page);
                if rows > 0 {
                    app.view(&prompt_id, frame, bottom);
                }
                return;
            }
            let areas = Self::layout_areas(frame.area(), metrics);

            app.view(&Id::Stream, frame, areas.stream);
            app.view(&Id::ActivityRow, frame, areas.activity);
            app.view(&Id::Checklist, frame, areas.todos);
            app.view(&Id::AgentBlocks, frame, areas.agents);
            if prompt_active {
                app.view(&prompt_id, frame, areas.prompt);
            }
            if !modal {
                app.view(&Id::Composer, frame, areas.composer);
            }
            if let Some(picker) = picker {
                if modal {
                    render_modal(frame, areas.status, picker, &theme);
                } else {
                    render_picker_inline(frame, areas.status, picker, &theme);
                }
            } else {
                app.view(&Id::StatusBar, frame, areas.status);
            }
            app.view(&Id::ModeLine, frame, areas.mode_line);
        })
    }

    /// The terminal's width as of the latest `Resized`.
    fn terminal_width(&self) -> u16 {
        self.ui.borrow().select(terminal_size).0
    }

    /// Sets the size directly, as a harness without a terminal does.
    #[cfg(test)]
    pub(crate) fn set_terminal_size(&mut self, width: u16, height: u16) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Resized(width, height));
    }

    /// Reads the terminal's size, the one read of it, and dispatches `Resized`. A terminal that
    /// cannot be read leaves the size as it was.
    fn read_terminal_size(&mut self) {
        if let Some(terminal) = self.terminal.as_ref()
            && let Ok((width, height)) = terminal.size()
        {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::Resized(width, height));
        }
    }

    /// Sends the Checklist a command; it is mounted for the Model's whole life.
    fn checklist_command(&mut self, cmd: &'static str) {
        if let Some(checklist) = self.app.get_component_mut(&Id::Checklist) {
            let _ = checklist.perform(Cmd::Custom(cmd));
        }
    }

    /// Back to the compact Checklist, at the top.
    fn collapse_checklist(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::CollapseChecklist);
        self.checklist_command(CHECKLIST_CMD_RESET_SCROLL);
    }

    fn todo_layout_metrics(
        &self,
        width: u16,
        height: u16,
        stream_line_count: usize,
    ) -> LayoutMetrics {
        let props = checklist_props(&self.agent, &self.ui, &self.theme);
        let todo_height = self
            .checklist_rows
            .borrow_mut()
            .desired_height(&props, width);
        let base = Self::layout_metrics(
            self.composer_line_count,
            stream_line_count,
            height,
            self.activity_visible(),
            self.active_picker.as_ref(),
            todo_height,
        );
        let available = height.saturating_sub(
            base.composer_height
                + base.status_height
                + base.mode_line_height
                + base.stream_composer_gap_height
                + base.activity_height
                + base.todo_height,
        );
        // The prompt takes what it needs above the composer, up to a cap, and always leaves the
        // stream its minimum. It is placed before the subagent blocks, which share what is left:
        // a prompt squeezed to a few rows cannot show the call it asks about.
        // The rows `sync` published for this frame, so the draw does not wrap the prompt again.
        let prompt_height = self.screen().prompt.map_or(0, |band| {
            band.rows
                .min(PROMPT_MAX_HEIGHT)
                .min(available.saturating_sub(MIN_STREAM_HEIGHT))
        });
        let blocks =
            agent_blocks_props(&self.agent, &self.agent_blocks_facts(), width, &self.theme);
        let agents_height = self
            .agent_blocks
            .borrow_mut()
            .desired_height(&blocks, available.saturating_sub(prompt_height) / 2);
        let mut metrics = Self::layout_metrics(
            self.composer_line_count,
            stream_line_count,
            height.saturating_sub(agents_height + prompt_height),
            self.activity_visible(),
            self.active_picker.as_ref(),
            todo_height,
        );
        metrics.agents_height = agents_height;
        metrics.prompt_height = prompt_height;
        metrics.viewport_height = metrics
            .viewport_height
            .saturating_add(agents_height)
            .saturating_add(prompt_height)
            .min(height);
        metrics
    }

    fn activity_visible(&self) -> bool {
        self.activity_row_props().visible()
    }

    /// Rows that must stay free for the stream, its gap and the Activity Row; the
    /// Composer's own minimum is reserved on top unless the Composer is hidden.
    fn rows_above_composer(activity_visible: bool) -> u16 {
        MIN_STREAM_HEIGHT
            + STREAM_COMPOSER_GAP_HEIGHT
            + if activity_visible { ACTIVITY_HEIGHT } else { 0 }
    }

    /// Heights of the Status Bar and Mode Line rows. In a short terminal they give way so the
    /// Composer keeps its text row: the Mode Line first, then the Status Bar. An open picker
    /// takes the Status Bar's place and always keeps at least one row. A Modal also pays for
    /// its title row and, with the Composer hidden, keeps none of the Composer's minimum height.
    fn footer_rows(
        terminal_height: u16,
        activity_visible: bool,
        picker: Option<&ActivePicker>,
    ) -> FooterRows {
        let composer_hidden = picker.is_some_and(ActivePicker::is_modal);
        let composer_reserve = if composer_hidden {
            0
        } else {
            MIN_COMPOSER_HEIGHT
        };
        let fixed = Self::rows_above_composer(activity_visible) + composer_reserve;
        let mode_line = if terminal_height >= fixed + STATUS_HEIGHT + MODE_LINE_HEIGHT {
            MODE_LINE_HEIGHT
        } else {
            0
        };
        let status = match picker {
            None if terminal_height >= fixed + STATUS_HEIGHT => STATUS_HEIGHT,
            None => 0,
            Some(active) => {
                let picker = active.state();
                let title_height = u16::from(composer_hidden);
                let body_height = match picker.kind() {
                    PickerKind::Help => 3,
                    _ => u16::try_from(picker.visible_items().len().max(1)).unwrap_or(u16::MAX),
                };
                let desired_height = body_height
                    .saturating_add(title_height)
                    .min(MAX_PICKER_STATUS_HEIGHT);
                let max_height = terminal_height
                    .saturating_sub(fixed)
                    .saturating_sub(mode_line)
                    .max(STATUS_HEIGHT);
                desired_height.min(max_height)
            }
        };
        FooterRows { status, mode_line }
    }

    fn composer_height(
        line_count: usize,
        terminal_height: u16,
        activity_visible: bool,
        footer: FooterRows,
    ) -> u16 {
        let preferred_height = u16::try_from(line_count)
            .unwrap_or(u16::MAX)
            .saturating_add(COMPOSER_BORDER_HEIGHT)
            .max(MIN_COMPOSER_HEIGHT);
        let reserved_height =
            Self::rows_above_composer(activity_visible) + footer.status + footer.mode_line;
        let max_height = terminal_height
            .saturating_sub(reserved_height)
            .max(MIN_COMPOSER_HEIGHT);

        preferred_height.min(max_height)
    }

    fn layout_metrics(
        line_count: usize,
        stream_line_count: usize,
        terminal_height: u16,
        activity_visible: bool,
        picker: Option<&ActivePicker>,
        desired_todo_height: u16,
    ) -> LayoutMetrics {
        let composer_hidden = picker.is_some_and(ActivePicker::is_modal);
        let activity_height = if activity_visible { ACTIVITY_HEIGHT } else { 0 };
        let footer = Self::footer_rows(terminal_height, activity_visible, picker);
        let (status_height, mode_line_height) = (footer.status, footer.mode_line);
        let composer_height = if composer_hidden {
            0
        } else {
            Self::composer_height(line_count, terminal_height, activity_visible, footer)
        };
        let reserved_height = STREAM_COMPOSER_GAP_HEIGHT
            + activity_height
            + status_height
            + mode_line_height
            + composer_height;
        // The Composer takes priority: long drafts may intentionally hide the checklist entirely.
        let todo_height = desired_todo_height
            .min(terminal_height.saturating_sub(reserved_height + MIN_STREAM_HEIGHT));
        let reserved_height = reserved_height + todo_height;
        let desired_stream_height = u16::try_from(stream_line_count)
            .unwrap_or(u16::MAX)
            .max(MIN_STREAM_HEIGHT);
        let desired_height = reserved_height.saturating_add(desired_stream_height);
        let viewport_height = desired_height.min(terminal_height);
        let stream_height = viewport_height
            .saturating_sub(status_height)
            .saturating_sub(mode_line_height)
            .saturating_sub(STREAM_COMPOSER_GAP_HEIGHT)
            .saturating_sub(activity_height)
            .saturating_sub(todo_height)
            .saturating_sub(composer_height)
            .max(MIN_STREAM_HEIGHT.min(viewport_height));

        LayoutMetrics {
            viewport_height,
            stream_height,
            stream_composer_gap_height: STREAM_COMPOSER_GAP_HEIGHT,
            activity_height,
            todo_height,
            agents_height: 0,
            prompt_height: 0,
            composer_height,
            status_height,
            mode_line_height,
        }
    }

    fn layout_areas(area: ratatui::layout::Rect, metrics: LayoutMetrics) -> LayoutAreas {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(metrics.stream_height),
                Constraint::Length(metrics.stream_composer_gap_height),
                Constraint::Length(metrics.activity_height),
                Constraint::Length(metrics.todo_height),
                Constraint::Length(metrics.agents_height),
                Constraint::Length(metrics.prompt_height),
                Constraint::Length(metrics.composer_height),
                Constraint::Length(metrics.status_height),
                Constraint::Length(metrics.mode_line_height),
            ])
            .split(area);

        LayoutAreas {
            stream: chunks[0],
            activity: chunks[2],
            todos: chunks[3],
            agents: chunks[4],
            prompt: chunks[5],
            composer: chunks[6],
            status: chunks[7],
            mode_line: chunks[8],
        }
    }
}

/// Stands in for the Agent in tests: a real `LiveSession` over a throwaway store, so a
/// published Session is the value the UI gates on.
#[cfg(test)]
struct TestPublisher {
    live: crate::agent::live_session::LiveSession,
    view: crate::agent::live_session::SessionView,
    _dir: tempfile::TempDir,
}

#[cfg(test)]
impl TestPublisher {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project =
            crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap();
        let store = crate::session_store::SessionStore::new(dir.path().into(), project);
        let (live, view) = crate::agent::live_session::LiveSession::start(
            store,
            crate::agent::live_session::StartupSessionMode::New,
        )
        .unwrap();
        Self {
            live,
            view,
            _dir: dir,
        }
    }
}

#[cfg(test)]
impl<T: MisoTerminal> Model<T> {
    /// Publishes `session` as the Agent would, without letting the UI observe it yet.
    fn publish_unsynced(&mut self, session: Session) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        if publisher.live.session().id() != session.id() {
            // A new Session starts without the previous one's live state, as `/clear` does.
            publisher
                .live
                .update(|current| current.live_mut().reset_for_new_session());
        }
        publisher.live.publish(&session);
        let view = publisher.view.clone();
        self.agent.borrow_mut().attach_view(view);
    }

    /// The Agent goes away: its Live Session is dropped, so the view reports itself closed.
    fn disconnect_agent(&mut self) {
        let publisher = self.publisher.take().expect("test model has a publisher");
        self.agent.borrow_mut().attach_view(publisher.view.clone());
        drop(publisher.live);
        self.observe_agent();
    }

    /// The root lists a new version of a child's Session in its published live state.
    pub(crate) fn publish_child(&mut self, child: Session) {
        self.update_published(|root| root.live_mut().put_child(child));
    }

    /// Runs the whole frame (`begin_frame`, `sync`, `view`): the test stand-in for one frame Tick.
    pub(crate) fn draw(&mut self) {
        self.draw_frame().unwrap();
    }

    /// Changes the published Session in place, as the Agent's `LiveSession::update` does, and
    /// applies it.
    pub(crate) fn update_published(&mut self, f: impl FnOnce(&mut Session)) {
        self.update_published_unsynced(f);
        self.read_terminal_size();
        self.observe_agent();
        self.sync();
    }

    /// Like `update_published`, without letting the UI observe the change yet.
    fn update_published_unsynced(&mut self, f: impl FnOnce(&mut Session)) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.live.update(f);
        let view = publisher.view.clone();
        self.agent.borrow_mut().attach_view(view);
    }

    /// The Agent accepts a submission: records the outcome in the published Session.
    pub(crate) fn accept_published(
        &mut self,
        id: uuid::Uuid,
        accepted: crate::agent::protocol::AcceptedSubmission,
    ) {
        self.update_published(|session| session.live_mut().set_submission(id, Ok(accepted)));
    }

    /// The Agent rejects a submission: records the outcome in the published Session.
    pub(crate) fn fail_published(
        &mut self,
        id: uuid::Uuid,
        error: crate::agent::protocol::AgentError,
    ) {
        self.update_published(|session| session.live_mut().set_submission(id, Err(error)));
    }

    /// Publishes `session` and applies it, the way one loop iteration does.
    pub(crate) fn publish(&mut self, session: Session) {
        self.publish_unsynced(session);
        self.read_terminal_size();
        self.observe_agent();
        self.sync();
    }
}

#[cfg(test)]
mod tests;
