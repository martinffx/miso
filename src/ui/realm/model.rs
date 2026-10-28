use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use crate::agent::live_session::SessionView;
use crate::agent::protocol::AcceptedSubmission;
use crate::agent::protocol::Builtin;
use crate::agent::protocol::{Command, Decision, DecisionRejection, FileReferenceFailureReason};
use crate::agent::protocol::{ProviderEntry, UiPicker};
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::shell::ShellOutputChunk;
use crate::agent::types::{
    Item, PromptFailure, ReasoningItemStatus, RestoredUserTurn, Session, ToolItemStatus, Turn,
    UserTurnStatus,
};
use crate::auth::CredentialStatus;
use crate::config::{ModelId, ProviderKind};
use crate::ui::realm::agents::InspectAction;
use crate::ui::realm::components::composer::{COMPOSER_LOCKED_ATTR, COMPOSER_SET_TEXT_CURSOR_ATTR};
use crate::ui::realm::components::permission_prompt::PermissionPrompt;
use crate::ui::realm::components::permissions::{
    PERMISSIONS_DATA_ATTR, PERMISSIONS_THEME_ATTR, PermissionsData, PermissionsPanel,
};
use crate::ui::realm::components::prompt::{
    Clock, PromptEvent, PromptKeys, is_focus_prompt_key, system_clock,
};
use crate::ui::realm::components::question_prompt::QuestionPrompt;
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, COMPOSER_CMD_FILE_PICKER_ACTIVE, COMPOSER_CMD_PICKER_ACTIVE,
    COMPOSER_CMD_PICKER_INACTIVE, COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR, COMPOSER_THEME_ATTR,
    Composer, GlobalEvents, StatusLine, StreamView,
};
use crate::ui::realm::composer_history::ComposerHistory;
use crate::ui::realm::file_reference::{
    FileReference, FileReferenceSearchOptions, discover_file_references_with_git_timeout_until,
    rank_file_references,
};
use crate::ui::realm::footer::{ExitConfirmation, GitSnapshot, mode_line, status_bar_line};
use crate::ui::realm::git_probe::{self, GitProbeFn, ProbeSchedule};
use crate::ui::realm::projection::{
    CommitBoundary, TurnRenderCache, committed_prefix_line_count, plan_line_commit,
    render_session_cached, render_session_lines_with_style_and_tick,
};
use crate::ui::realm::prompts::{
    ApprovalCall, ItemState, Owner, PromptHead, PromptQueue, WaitingQuestion, waiting_sessions,
};
use crate::ui::realm::slash::{
    ModeCatalogEntry, PickerItem, PickerKind, PickerState, mode_catalog, model_catalog,
    render_modal, render_picker_inline, theme_catalog,
};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::{
    AgentCommandSink, Id, InterruptSource, RealmApp, RenderProjection, TurnSummary, UiMsg,
};
use crate::ui::theme::UiTheme;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Text;
use tui_realm_textarea::TEXTAREA_CURSOR_STYLE;
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::event::NoUserEvent;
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
const STREAM_COMPOSER_GAP_HEIGHT: u16 = 1;
const ACTIVITY_HEIGHT: u16 = 1;
const STATUS_HEIGHT: u16 = 1;
const MODE_LINE_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;
const MAX_PICKER_STATUS_HEIGHT: u16 = 10;
const AGENT_COMMAND_CHANNEL_CLOSED_ERROR: &str = "agent command channel closed";

/// The prompt head and the number of waiting sessions the chip counts, as last applied.
#[derive(Default, PartialEq)]
struct AppliedPrompt {
    head: Option<PromptHead>,
    waiting: usize,
}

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

/// True while any assistant turn has a Running Reasoning item, so its spinner
/// needs a fresh tick each frame; false otherwise, so a cache keyed on this
/// (rather than the raw tick counter) stays valid across idle ticks.
pub(super) fn session_needs_tick_reprojection(session: &Session) -> bool {
    session.turns().iter().any(|turn| match &**turn {
        crate::agent::types::Turn::Assistant(assistant) => assistant.items().iter().any(|item| {
            matches!(
                &**item,
                Item::Reasoning(thinking) if thinking.status() == ReasoningItemStatus::Running
            )
        }),
        crate::agent::types::Turn::User(_)
        | crate::agent::types::Turn::DelegatedResult(_)
        | crate::agent::types::Turn::Summary(_) => false,
    })
}

/// Where the last Native Scrollback commit ended and the width it was measured
/// at. Re-measured against the live session when the width changes.
struct CommittedBoundary {
    boundary: Option<CommitBoundary>,
    width: u16,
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

/// What the UI is busy with, derived from the turn and any pending submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Awaiting,
    Streaming,
    AwaitingToolResponse,
    Interrupted,
    Error,
    Idle,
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
    command_sink: Option<AgentCommandSink>,
    /// The Session the Agent publishes; the root Session comes from here, never from events.
    view: Option<SessionView>,
    #[cfg(test)]
    publisher: Option<TestPublisher>,
    #[cfg(test)]
    snapshot_applications: usize,
    latest_session: Option<Session>,
    agents: super::agents::AgentViews,
    permission_prompt: PermissionPrompt,
    /// Where the keyboard goes back to once the prompt on screen is gone.
    prompt_return_focus: Option<Id>,
    /// The calls the permission prompt shows, with the session that owns them.
    prompt_calls: Option<(Owner, Vec<(ApprovalCall, ItemState)>)>,
    /// Whether the prompt on screen, not the composer, has the keyboard.
    prompt_focused: bool,
    prompt_queue: PromptQueue,
    /// What was last pushed to the prompt components, so a snapshot that leaves it unchanged
    /// does not reset their scroll or selection.
    applied_prompt: AppliedPrompt,
    todo_view: crate::ui::realm::components::todos::TodoView,
    awaiting: Option<AwaitingSubmission>,
    /// Accepted Composer submissions for this Miso run, across Sessions.
    history: ComposerHistory,
    agent_disconnected: bool,
    buffered_restorations: Vec<(uuid::Uuid, Vec<RestoredUserTurn>)>,
    inserted_restorations: HashSet<(uuid::Uuid, uuid::Uuid)>,
    /// The last preparation failures shown, so a published list is acted on once.
    handled_preparation: std::collections::HashMap<uuid::Uuid, u64>,
    /// The failure message on show, kept across Session versions until the next submit.
    failure_notice: Option<String>,
    /// The prompt failures already acted on, by prompt; see `apply_prompt_failures`.
    handled_prompt_failures:
        std::collections::HashMap<crate::agent::types::PromptKey, Arc<PromptFailure>>,
    projection: RenderProjection,
    committed_boundary: Option<CommittedBoundary>,
    render_cache: Option<SessionRenderCache>,
    /// Finished turns of the last render, so only turns whose `Arc` changed are projected.
    turn_cache: TurnRenderCache,
    stream_line_count: usize,
    turn: TurnSummary,
    status_tick: usize,
    cursor_tick: usize,
    cursor_visible: bool,
    composer_line_count: usize,
    git: Option<GitSnapshot>,
    git_probe: Option<GitProbeFn>,
    git_schedule: ProbeSchedule,
    clock: Clock,
    exit: ExitConfirmation,
    quit: bool,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    redraw: bool,
    theme: UiTheme,
    theme_name: String,
    selection_metadata: StartupSelectionMetadata,
    pending_model: Option<ModelId>,
    /// The Agent error already acted on, so a later frame that still carries it does not clear a
    /// newer `pending_model` again.
    handled_error: Option<Arc<crate::agent::protocol::AgentError>>,
    active_picker: Option<ActivePicker>,
    file_references: Vec<FileReference>,
    agent_catalog: Option<Arc<crate::agent::definitions::AgentCatalog>>,
    file_reference_search_generation: u64,
    active_file_reference_search_generation: Arc<AtomicU64>,
    file_reference_search_state: Arc<Mutex<FileReferenceSearchState>>,
    background_tx: tokio::sync::mpsc::UnboundedSender<UiMsg>,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    spawn_file_reference_search: bool,
    startup_banner_inserted: bool,
    question_prompt: QuestionPrompt,
    /// The question the prompt shows, and whether its reply is already on its way.
    question_shown: Option<(QuestionId, ItemState)>,
    /// Whether the permissions panel is mounted and taking the frame.
    permissions_open: bool,
}

struct SessionRenderCache {
    width: u16,
    theme: UiTheme,
    thinking_tick: usize,
    rendered: Arc<crate::ui::realm::projection::RenderedSession>,
}

/// Whether `replan_latest_session`'s cache needs rebuilding: true when there
/// is no cache yet, or when the content width, theme, or thinking tick it was built for no
/// longer matches (screen *height* and other cosmetic state deliberately
/// don't invalidate the cache). Exercising this directly, rather than only
/// by counting rebuilds through a full `Model` via a `#[cfg(test)]` counter,
/// is what lets `Model` drop its `projection_builds` field: the
/// skip-when-unchanged guarantee lives here, deterministically.
fn session_render_cache_stale(
    cache: Option<&SessionRenderCache>,
    width: u16,
    theme: &UiTheme,
    thinking_tick: usize,
) -> bool {
    cache.is_none_or(|cache| {
        cache.width != width || &cache.theme != theme || cache.thinking_tick != thinking_tick
    })
}

/// The live output of every running tool, derived from the progress the Agent published.
fn live_shell_output(
    session: &Session,
) -> std::collections::HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>> {
    let progress = session.live().tool_progress();
    if progress.is_empty() {
        return Default::default();
    }
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant.items()),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match &**item {
            Item::Tool(tool) if tool.status() == ToolItemStatus::Running => {
                let progress = progress.get(&tool.id())?;
                let chunks = (tool.name() == "shell")
                    .then(|| {
                        progress
                            .data
                            .as_ref()
                            .and_then(|data| data.get("chunks"))
                            .and_then(|value| serde_json::from_value(value.clone()).ok())
                    })
                    .flatten()
                    .unwrap_or_else(|| vec![ShellOutputChunk::Stdout(progress.text.clone())]);
                Some((tool.id(), chunks))
            }
            _ => None,
        })
        .collect()
}

struct ModelOpts<T = RealmTerminal> {
    command_sink: Option<AgentCommandSink>,
    terminal: Option<T>,
    theme: UiTheme,
    selection_metadata: StartupSelectionMetadata,
    /// The time source of the model and its prompts; tests move it by hand.
    clock: Clock,
}

impl ModelOpts<RealmTerminal> {
    fn runtime(
        command_sink: AgentCommandSink,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            command_sink: Some(command_sink),
            terminal: Some(RealmTerminal::new()?),
            theme,
            selection_metadata,
            clock: system_clock(),
        })
    }
}

#[cfg(test)]
impl<T> ModelOpts<T> {
    fn test(theme: UiTheme) -> Self {
        Self {
            command_sink: None,
            terminal: None,
            theme,
            selection_metadata: StartupSelectionMetadata::default(),
            clock: system_clock(),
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

    fn with_command_sink(mut self, command_sink: AgentCommandSink) -> Self {
        self.command_sink = Some(command_sink);
        self
    }
}

impl Model<RealmTerminal> {
    pub fn new_with_io(
        command_sink: AgentCommandSink,
        view: SessionView,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        let mut model = Self::new(ModelOpts::runtime(command_sink, theme, selection_metadata)?)?;
        model.view = Some(view);
        Ok(model)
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
        let active_file_reference_search_generation = Arc::new(AtomicU64::new(0));
        let file_reference_search_state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        let mut model = Self {
            app: Self::runtime_app_with_composer(Composer::with_theme(opts.theme.clone()))
                .map_err(|err| io::Error::other(err.to_string()))?,
            terminal: opts.terminal,
            command_sink: opts.command_sink,
            view: None,
            #[cfg(test)]
            publisher: None,
            #[cfg(test)]
            snapshot_applications: 0,
            latest_session: None,
            agents: Default::default(),
            permission_prompt: PermissionPrompt::new(opts.theme.clone(), opts.clock.clone()),
            prompt_return_focus: None,
            prompt_calls: None,
            prompt_focused: false,
            prompt_queue: Default::default(),
            applied_prompt: AppliedPrompt::default(),
            todo_view: Default::default(),
            awaiting: None,
            history: ComposerHistory::new(),
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            handled_preparation: std::collections::HashMap::new(),
            failure_notice: None,
            handled_prompt_failures: std::collections::HashMap::new(),
            projection: RenderProjection::default(),
            committed_boundary: None,
            render_cache: None,
            turn_cache: TurnRenderCache::default(),
            stream_line_count: 0,
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            git: None,
            git_probe: Some(Arc::new(git_probe::probe) as GitProbeFn),
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            exit: ExitConfirmation::Disarmed,
            quit: false,
            external_quit: None,
            redraw: true,
            theme: opts.theme.clone(),
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            handled_error: None,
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
            question_prompt: QuestionPrompt::new(opts.theme.clone(), opts.clock.clone()),
            question_shown: None,
            permissions_open: false,
        };
        model.refresh_themed_components();
        Ok(model)
    }

    #[cfg(test)]
    fn new_test(opts: ModelOpts<T>) -> ApplicationResult<Self> {
        let test_publisher = TestPublisher::new();
        let theme_name = theme_name_for(&opts.theme, &opts.selection_metadata.current_theme);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let active_file_reference_search_generation = Arc::new(AtomicU64::new(0));
        let file_reference_search_state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        let mut model = Self {
            app: Self::validation_app()?,
            terminal: opts.terminal,
            command_sink: opts.command_sink,
            // Attached by the first `publish`, so a Model that never publishes sees no Session.
            view: None,
            publisher: Some(test_publisher),
            snapshot_applications: 0,
            latest_session: None,
            agents: Default::default(),
            permission_prompt: PermissionPrompt::new(opts.theme.clone(), opts.clock.clone())
                .without_dwell(),
            prompt_return_focus: None,
            prompt_calls: None,
            prompt_focused: false,
            prompt_queue: Default::default(),
            applied_prompt: AppliedPrompt::default(),
            todo_view: Default::default(),
            awaiting: None,
            history: ComposerHistory::new(),
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            handled_preparation: std::collections::HashMap::new(),
            failure_notice: None,
            handled_prompt_failures: std::collections::HashMap::new(),
            projection: RenderProjection::default(),
            committed_boundary: None,
            render_cache: None,
            turn_cache: TurnRenderCache::default(),
            stream_line_count: 0,
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            git: None,
            git_probe: None,
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            exit: ExitConfirmation::Disarmed,
            quit: false,
            external_quit: None,
            redraw: true,
            theme: opts.theme.clone(),
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            handled_error: None,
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
            question_prompt: QuestionPrompt::new(opts.theme.clone(), opts.clock.clone())
                .without_dwell(),
            question_shown: None,
            permissions_open: false,
        };
        model.refresh_themed_components();
        Ok(model)
    }

    #[cfg(test)]
    fn validation_app() -> ApplicationResult<RealmApp> {
        Self::app_with_composer(Composer::new(), EventListenerCfg::default())
    }

    fn runtime_app_with_composer(composer: Composer) -> ApplicationResult<RealmApp> {
        Self::app_with_composer(composer, Self::event_listener_config())
    }

    fn app_with_composer(
        composer: Composer,
        listener_cfg: EventListenerCfg<NoUserEvent>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), Vec::new())?;
        app.mount(Id::Approval, Box::new(PromptKeys), Vec::new())?;
        app.mount(Id::Question, Box::new(PromptKeys), Vec::new())?;
        app.mount(Id::Stream, Box::new(StreamView::new()), Vec::new())?;
        app.mount(Id::Activity, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(Id::Status, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(Id::ModeLine, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(
            Id::GlobalEvents,
            Box::new(GlobalEvents::new()),
            Self::global_event_subscriptions(),
        )?;
        app.mount(
            Id::AgentInspector,
            Box::new(GlobalEvents::new()),
            Vec::new(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    fn global_event_subscriptions() -> Vec<Sub<Id, NoUserEvent>> {
        vec![
            Sub::new(EventClause::Tick, SubClause::Always),
            Sub::new(EventClause::WindowResize, SubClause::Always),
        ]
    }

    fn event_listener_config() -> EventListenerCfg<NoUserEvent> {
        // The Agent is read through the `SessionView` each frame; tui-realm owns terminal
        // input and ticks here, without the old custom input task.
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(Duration::from_millis(250))
    }

    /// One event per tick, so each key is routed after the effects of the one before it. While a
    /// prompt is on screen it takes every event already queued (up to a handful) instead, so a
    /// burst of keys is handled before the next frame and the prompt cannot be re-armed between
    /// two of them. Keys that reach the prompt after the keyboard moved on are forwarded.
    fn poll_strategy(prompt_active: bool) -> PollStrategy {
        if prompt_active {
            PollStrategy::UpTo(8, Duration::from_millis(16))
        } else {
            PollStrategy::Once(Duration::from_millis(16))
        }
    }

    /// Commit a turn change: refresh the Activity Row, which carries turn state (including
    /// interrupted and error), and ask for a fresh Git Snapshot when active work ended.
    fn set_turn(&mut self, turn: TurnSummary) {
        let work_ended = self.turn.ends_work_when_replaced_by(&turn);
        self.turn = turn;
        self.refresh_activity();
        if work_ended {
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
            self.refresh_status();
            self.redraw = true;
        }
        if self.git_schedule.finished()
            && let Some(probe) = self.git_probe.clone()
        {
            self.spawn_git_probe(probe);
        }
    }

    fn disarm_exit(&mut self) {
        if self.exit.disarm() {
            self.refresh_mode_line();
        }
    }

    /// What the UI is busy with. A pending submission counts as busy until the Agent
    /// answers, but an interruption or error is shown over it.
    fn activity(&self) -> Activity {
        match &self.turn {
            TurnSummary::Interrupted => Activity::Interrupted,
            TurnSummary::Error(_) => Activity::Error,
            _ if self.awaiting.is_some() => Activity::Awaiting,
            TurnSummary::Streaming => Activity::Streaming,
            TurnSummary::AwaitingToolResponse => Activity::AwaitingToolResponse,
            TurnSummary::Idle => Activity::Idle,
        }
    }

    fn activity_text(&self) -> String {
        if self.agent_disconnected {
            return self.exception_text();
        }
        if self.is_materializing() {
            return "Reading files...".into();
        }
        match self.activity() {
            Activity::Awaiting | Activity::Streaming => {
                crate::ui::realm::thinking_indicator::live_activity_status(self.status_tick)
            }
            Activity::AwaitingToolResponse => "awaiting tool response".to_string(),
            Activity::Interrupted | Activity::Error | Activity::Idle => self.exception_text(),
        }
    }

    fn exception_text(&self) -> String {
        match &self.turn {
            TurnSummary::Interrupted => "interrupted".to_string(),
            TurnSummary::Error(err) => format!("error: {}", SafeText::from_raw(err).as_str()),
            TurnSummary::Idle | TurnSummary::Streaming | TurnSummary::AwaitingToolResponse => {
                String::new()
            }
        }
    }

    fn turn_from_session(session: &Session) -> TurnSummary {
        if session.is_in_flight()
            || session.has_pending_user_turn()
            || session.has_submitting_user_turn()
            || session.turns().iter().any(|turn| matches!(&**turn, Turn::User(user) if user.status() == UserTurnStatus::Materializing))
        {
            TurnSummary::Streaming
        } else if session.has_active_assistant_turn() {
            TurnSummary::AwaitingToolResponse
        } else if session.last_turn_interrupted() {
            TurnSummary::Interrupted
        } else {
            TurnSummary::Idle
        }
    }

    fn refresh_activity(&mut self) {
        let _ = self.app.attr(
            &Id::Activity,
            Attribute::Content,
            AttrValue::String(self.activity_text()),
        );
    }

    fn refresh_status(&mut self) {
        let line = status_bar_line(&self.status_model(), self.git.as_ref(), &self.theme);
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Content,
            AttrValue::Text(Text::from(line)),
        );
    }

    fn refresh_mode_line(&mut self) {
        let line = mode_line(
            &self.selection_metadata.current_mode,
            &self.exit,
            self.now(),
            &self.theme,
        );
        let _ = self.app.attr(
            &Id::ModeLine,
            Attribute::Content,
            AttrValue::Text(Text::from(line)),
        );
    }

    fn refresh_cursor_style(&mut self) {
        let style = if self.cursor_visible {
            self.theme.accent_bold.reversed()
        } else {
            Style::default()
        };
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(TEXTAREA_CURSOR_STYLE),
            AttrValue::Style(style),
        );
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
        self.restore_input_focus();
        self.refresh_cursor_style();
    }

    pub fn send_agent_command(&self, command: Command) -> bool {
        if let Some(command_sink) = &self.command_sink {
            return command_sink.send(command).is_ok();
        }

        false
    }

    fn send_agent_command_or_error(&mut self, command: Command) -> bool {
        let sent = self.send_agent_command(command);
        if !sent && self.command_sink.is_some() {
            self.set_turn(TurnSummary::Error(
                AGENT_COMMAND_CHANNEL_CLOSED_ERROR.to_string(),
            ));
            self.redraw = true;
        }
        sent
    }

    /// Applies what the Agent published since the last frame, and notices once it is gone.
    pub fn observe_agent(&mut self) {
        self.sync_session();

        if self.agent_disconnected || !self.view.as_ref().is_some_and(SessionView::is_closed) {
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
            if !matches!(self.turn, TurnSummary::Error(_)) {
                self.set_turn(TurnSummary::Error(
                    AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into(),
                ));
            }
            // `agent_disconnected` changed even when the turn was already an error.
            self.refresh_activity();
        }
    }

    /// Applies the published Session when it is new or its revision moved. The UI draws every
    /// frame, but the re-projection and the prompt rebuild are not free per frame.
    pub(crate) fn sync_session(&mut self) {
        let Some(view) = &self.view else {
            return;
        };
        let session = view.observe();
        if self.latest_session.as_ref().is_some_and(|latest| {
            latest.id() == session.id() && latest.live().revision() == session.live().revision()
        }) {
            return;
        }
        self.set_turn(Self::turn_from_session(&session));
        self.apply_session_snapshot(session.clone());
        self.apply_live_state(&session);
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    /// Reads the live-only state the Agent published: the mode, the restored user turns, the
    /// preparation failures and the last error. The mode and error are rendered from the value;
    /// restorations are keyed by turn id and failures are acted on when the list changes (the list is emptied on the next submit), so a skipped or repeated
    /// version neither loses nor duplicates them.
    fn apply_live_state(&mut self, session: &Session) {
        let live = session.live();
        // `sync_session` reset the turn from the Session; a failure stays on show until the
        // next submit.
        if let Some(notice) = self.failure_notice.clone() {
            self.set_turn(TurnSummary::Error(notice));
        }
        if !live.mode().is_empty() && live.mode() != self.selection_metadata.current_mode {
            self.selection_metadata.current_mode = live.mode().to_owned();
            self.refresh_mode_line();
        }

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

        // Each batch has its own epoch, so an identical batch after a resubmit is shown again
        // and a skipped version loses nothing. A child's batches are read from its nested Session.
        for owner in std::iter::once(session).chain(live.children().iter().map(|(_, child)| child))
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
            }
        }

        if let Some(error) = live.error() {
            if !self
                .handled_error
                .as_ref()
                .is_some_and(|handled| Arc::ptr_eq(handled, error))
            {
                self.handled_error = Some(Arc::clone(error));
                // A rejected model switch leaves the old model in force.
                self.pending_model = None;
                self.refresh_status();
            }
            self.set_turn(TurnSummary::Error(error.to_string()));
        }

        // The root's refusal of a child's approval and the child's own rejection can name the
        // same prompt; the root's entry is the one acted on.
        let mut failures = std::collections::HashMap::new();
        for (key, failure) in live.prompt_failures().iter().chain(
            live.children()
                .iter()
                .flat_map(|(_, child)| child.live().prompt_failures().iter()),
        ) {
            failures.entry(*key).or_insert(failure);
        }
        self.apply_prompt_failures(&failures);

        if let Some(outcome) = live.submission()
            && self.is_awaiting(outcome.id)
        {
            match &outcome.result {
                Ok(accepted) => self.finish_accepted_submission(accepted.clone()),
                Err(error) => {
                    self.finish_failed_submission();
                    self.show_failure(error.to_string());
                    self.redraw = true;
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
        self.failure_notice = Some(message.clone());
        self.set_turn(TurnSummary::Error(message));
    }

    pub(crate) fn apply_session_snapshot(&mut self, session: Session) {
        #[cfg(test)]
        {
            self.snapshot_applications += 1;
        }
        let is_new_session = self
            .latest_session
            .as_ref()
            .is_some_and(|latest| latest.id() != session.id());

        let completed_todos = |session: &Session| {
            session.turns().iter().filter_map(|turn| match &**turn {
                Turn::Assistant(assistant) => Some(assistant.items()),
                _ => None,
            }).flatten().filter(|item| matches!(&***item,
                Item::Tool(tool) if tool.name() == "todo" && tool.status() == ToolItemStatus::Completed
            )).count()
        };
        if is_new_session || session.todos().is_empty() {
            self.todo_view = Default::default();
        } else if self.latest_session.as_ref().is_none_or(|latest| {
            latest.todos() != session.todos()
                || completed_todos(latest) != completed_todos(&session)
        }) {
            self.todo_view.reset_scroll();
        }

        if is_new_session {
            self.failure_notice = None;
            let was_inspecting = self.agents.clear();
            self.prompt_return_focus = None;
            self.prompt_focused = false;
            self.prompt_queue.clear();
            self.applied_prompt = AppliedPrompt::default();
            self.question_prompt.forget_all();
            self.show_prompt(None);
            if was_inspecting {
                let _ = self.app.active(&Id::Composer);
            }
            self.projection = RenderProjection::default();
            self.committed_boundary = None;
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::Text(Text::default()),
            );
        }

        if self.pending_model.as_ref() == Some(&session.settings().model) {
            self.pending_model = None;
        }
        self.agents.sync(session.live().children());
        self.agents.record_delivered_results(&session);
        self.latest_session = Some(session.clone());
        self.refresh_prompts();
        self.refresh_permissions_panel();
        self.refresh_agent_picker();
        self.replan_session(&session);
    }

    fn replan_latest_session(&mut self) {
        let Some(session) = self.latest_session.as_ref() else {
            return;
        };
        let width = self.current_stream_width();
        let thinking_tick = if self.latest_session_needs_tick_reprojection() {
            self.status_tick
        } else {
            0
        };
        if session_render_cache_stale(
            self.render_cache.as_ref(),
            width,
            &self.theme,
            thinking_tick,
        ) {
            self.render_cache = Some(SessionRenderCache {
                width,
                theme: self.theme.clone(),
                thinking_tick,
                rendered: Arc::new(render_session_cached(
                    session,
                    &self.theme,
                    width,
                    thinking_tick,
                    &live_shell_output(session),
                    true,
                    &mut self.turn_cache,
                )),
            });
        }
        let rendered = Arc::clone(&self.render_cache.as_ref().unwrap().rendered);
        self.apply_rendered_session(&rendered);
    }

    fn latest_session_needs_tick_reprojection(&self) -> bool {
        self.latest_session
            .as_ref()
            .is_some_and(session_needs_tick_reprojection)
    }

    fn replan_session(&mut self, session: &Session) {
        let width = self.current_stream_width();
        let thinking_tick = if self.latest_session_needs_tick_reprojection() {
            self.status_tick
        } else {
            0
        };
        let rendered = Arc::new(render_session_cached(
            session,
            &self.theme,
            width,
            thinking_tick,
            &live_shell_output(session),
            true,
            &mut self.turn_cache,
        ));
        self.apply_rendered_session(&rendered);
        self.render_cache = Some(SessionRenderCache {
            width,
            theme: self.theme.clone(),
            thinking_tick,
            rendered,
        });
    }

    fn apply_rendered_session(&mut self, rendered: &crate::ui::realm::projection::RenderedSession) {
        if self.agents.is_inspecting() {
            return;
        }
        // Events can arrive between Esc and the next draw. Restore the root
        // screen before any newly stable lines enter native scrollback.
        if let Some(terminal) = self.terminal.as_mut()
            && let Err(error) = terminal.set_inspection(false)
        {
            tracing::warn!(%error, "failed to leave agent inspector");
            return;
        }
        let width = self.current_stream_width();
        if let Some(committed) = &self.committed_boundary
            && committed.width != width
        {
            // Recompute the same committed logical prefix at the new width;
            // old physical line counts would duplicate history after resize.
            let thinking_tick = self.status_tick;
            self.projection.committed_line_count = self
                .latest_session
                .as_ref()
                .and_then(|session| {
                    committed_prefix_line_count(
                        session,
                        committed.boundary.as_ref(),
                        &self.theme,
                        width,
                        thinking_tick,
                    )
                })
                .unwrap_or_else(|| {
                    tracing::warn!("committed boundary missing from the live session");
                    rendered.stable_line_count
                });
        }
        let next_committed = self
            .projection
            .committed_line_count
            .max(rendered.stable_line_count);
        let stream_height =
            self.current_stream_height(rendered.lines.len().saturating_sub(next_committed));
        let plan = plan_line_commit(
            rendered,
            self.projection.committed_line_count,
            stream_height,
        );

        let mut history_inserted = true;
        if !plan.newly_committed.is_empty()
            && let Some(terminal) = self.terminal.as_mut()
            && let Err(err) = terminal.insert_history(plan.newly_committed)
        {
            tracing::warn!(error = %err, "failed to insert finalized output into terminal history");
            history_inserted = false;
        }

        let visible_tail = if history_inserted {
            if self.projection.committed_line_count != plan.next_committed_line_count
                || self.committed_boundary.is_none()
            {
                self.committed_boundary =
                    self.latest_session.is_some().then(|| CommittedBoundary {
                        boundary: rendered.boundary.clone(),
                        width,
                    });
            } else if let Some(committed) = self.committed_boundary.as_mut() {
                committed.width = width;
            }
            self.projection.committed_line_count = plan.next_committed_line_count;
            plan.visible_tail
        } else {
            let remaining = rendered
                .lines
                .len()
                .saturating_sub(self.projection.committed_line_count);
            let height = usize::from(self.current_stream_height(remaining));
            let start = self
                .projection
                .committed_line_count
                .max(rendered.lines.len().saturating_sub(height))
                .min(rendered.lines.len());
            rendered.lines[start..].to_vec()
        };
        self.stream_line_count = rendered
            .lines
            .len()
            .saturating_sub(self.projection.committed_line_count);

        let next_live_text = Self::rendered_lines_to_safe_text(&visible_tail);

        if self.projection.live_text.as_str() != next_live_text.as_str() {
            self.projection.live_text = next_live_text.clone();
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::Text(Text::from(visible_tail)),
            );
        }
    }

    fn current_stream_height(&self, stream_line_count: usize) -> u16 {
        let Some(terminal) = self.terminal.as_ref() else {
            return u16::MAX;
        };

        let (width, height) = terminal.size().unwrap_or((80, 24));
        self.todo_layout_metrics(width, height, stream_line_count)
            .stream_height
    }

    fn current_stream_width(&self) -> u16 {
        self.terminal
            .as_ref()
            .and_then(|terminal| terminal.size().ok().map(|(width, _)| width))
            .unwrap_or(0)
    }

    fn rendered_lines_to_safe_text(rendered: &[ratatui::text::Line<'static>]) -> SafeText {
        let text = rendered
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        SafeText::from_raw(&text)
    }

    pub fn update(&mut self, msg: UiMsg) {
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
                    self.todo_view.toggle();
                    self.redraw = true;
                }
            }
            UiMsg::PageTodos(down) => {
                if self.todo_view.is_full() && !self.prompt_active() && self.active_picker.is_none()
                {
                    let (width, height) = self
                        .terminal
                        .as_ref()
                        .and_then(|terminal| terminal.size().ok())
                        .unwrap_or((80, 24));
                    let metrics = self.todo_layout_metrics(width, height, self.stream_line_count);
                    if let Some(session) = &self.latest_session {
                        self.todo_view.page(
                            down,
                            &session.todos().iter().cloned().collect::<Vec<_>>(),
                            width,
                            metrics.todo_height,
                        );
                    }
                    self.redraw = true;
                }
            }
            UiMsg::QuestionReply(response) => self.reply_to_question(response),
            UiMsg::SubmitComposer(text) => self.submit_composer(text),
            UiMsg::Decide(id, decision) => self.decide(id, decision),
            UiMsg::PromptKey(key) => self.prompt_key(key),
            UiMsg::FocusPrompt => self.toggle_prompt_focus(),
            UiMsg::PermissionsAdd(rule) => {
                self.send_agent_command_or_error(Command::AddSessionShellRules(vec![rule]));
            }
            UiMsg::PermissionsRemove(rule) => {
                self.send_agent_command_or_error(Command::RemoveSessionShellRule(rule));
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
                } else {
                    self.redraw = true;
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
            UiMsg::Redraw => self.redraw = true,
            UiMsg::Interrupt(source) => self.interrupt(source),
            #[cfg(test)]
            UiMsg::Quit => self.quit = true,
        }
    }

    /// A decision the agent did not apply leaves its call as it was. Only that call is offered
    /// again, and only if a snapshot still lists it as waiting; the user is told why either way.
    fn decision_rejected(&mut self, id: crate::agent::types::ItemId, reason: DecisionRejection) {
        self.prompt_queue.reject(id);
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
        self.redraw = true;
    }

    fn restore_input_focus(&mut self) {
        let target = if self.prompt_active() && self.prompt_focused {
            self.prompt_focus_id()
        } else if self.permissions_open {
            Id::Permissions
        } else {
            let previous = if self.prompt_active() {
                None
            } else {
                self.prompt_return_focus.take()
            };
            if self.agents.is_inspecting() {
                Id::AgentInspector
            } else if previous == Some(Id::Stream) {
                Id::Stream
            } else {
                Id::Composer
            }
        };
        let _ = self.app.active(&target);
        self.permission_prompt.set_focused(target == Id::Approval);
        self.question_prompt.set_focused(target == Id::Question);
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
            self.question_prompt.is_drawn()
        } else {
            self.permission_prompt.is_drawn()
        }
    }

    /// The component that takes the keyboard when the prompt on screen has it.
    fn prompt_focus_id(&self) -> Id {
        if self.question_active() {
            Id::Question
        } else {
            Id::Approval
        }
    }

    /// Offers question `id` again with `error`, keeping what the user answered.
    fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.prompt_queue.reject(id.tool_item_id);
        self.question_prompt.fail(&id, error);
        if self.question_shown.is_none_or(|(shown, _)| shown != id) {
            self.show_failure(format!("the answer was not applied: {error}"));
        }
        self.refresh_prompts();
        self.redraw = true;
    }

    /// Hides the question without an answer going to the agent, when none ever can.
    fn dismiss_question(&mut self) {
        self.show_prompt(None);
        self.applied_prompt = AppliedPrompt {
            head: self.prompt_queue.head(),
            waiting: self.prompt_queue.sessions_waiting(),
        };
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
            self.prompt_queue.mark_sent(id.tool_item_id);
            self.refresh_prompts();
        } else {
            self.fail_question(id, AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
            if declined {
                self.set_turn(TurnSummary::Error(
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
        self.refresh_activity();
        Some(awaiting)
    }

    fn finish_failed_submission(&mut self) {
        self.take_awaiting();
        self.flush_restorations();
        self.redraw = true;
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
        self.redraw = true;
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
            self.send_agent_command_or_error(Command::AcknowledgeRestoration {
                session_id,
                turn_ids: turns.iter().map(|turn| turn.turn_id).collect(),
            });
        }
    }

    fn is_materializing(&self) -> bool {
        self.latest_session.as_ref().is_some_and(|session| session.turns().iter().any(|turn| matches!(&**turn, Turn::User(user) if user.status() == UserTurnStatus::Materializing)))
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
            self.set_turn(TurnSummary::Idle);
        }
        // Without an Agent to answer, `/quit` is the one built-in the UI can honour.
        if self.agent_disconnected && crate::command::registry::is_quit(&text) {
            self.quit = true;
            return;
        }
        let submission_id = uuid::Uuid::new_v4();
        // The Agent owns what the text means and whether it is acceptable
        // (blank, oversized, blocked Skill); the UI sends it unchanged.
        if self.command_sink.is_some()
            && !self.send_agent_command_or_error(Command::SubmitComposer {
                submission_id,
                text: text.clone(),
            })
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
        self.failure_notice = None;
        self.set_composer_locked(true);
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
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
        self.prompt_queue.observe(waiting);
        let head = self.prompt_queue.head();
        let applied = AppliedPrompt {
            head: head.clone(),
            waiting: self.prompt_queue.sessions_waiting(),
        };
        if applied == self.applied_prompt {
            return;
        }
        self.applied_prompt = applied;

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

    /// Shows the head's prompt, or hides whatever is shown when nothing waits.
    fn show_prompt(&mut self, next: Option<Shown>) {
        let was_active = self.prompt_active();
        let Some(next) = next else {
            self.prompt_calls = None;
            self.question_shown = None;
            if was_active {
                self.prompt_focused = false;
                self.restore_input_focus();
            }
            self.redraw = true;
            return;
        };
        if !was_active {
            self.prompt_return_focus = self.app.focus().copied();
            // The prompt only takes the keyboard from an idle composer or the stream, never from
            // the Permissions page or the inspector, never from a draft in progress and never
            // from an open picker, so what the user is typing or choosing is not answered by
            // accident.
            self.prompt_focused = match self.app.focus() {
                Some(Id::Composer) => {
                    self.composer_text().is_empty() && self.active_picker.is_none()
                }
                Some(Id::Stream) => true,
                _ => false,
            };
        }
        match next {
            Shown::Calls(owner, calls) => {
                // A new permission prompt resets the checklist to its compact view so the prompt
                // has room; a question leaves it as it is.
                if !self.approval_active() {
                    self.todo_view = Default::default();
                }
                let (Owner::Root(id) | Owner::Child(id)) = owner;
                let name = self.agents.session_label(id).unwrap_or("Session");
                let label = format!("{name} ({id})");
                let waiting = self.prompt_queue.sessions_waiting();
                self.permission_prompt.set_calls(&label, waiting, &calls);
                self.question_shown = None;
                self.prompt_calls = Some((owner, calls));
            }
            Shown::Question(question, state) => {
                self.question_prompt.set_question(&question, state);
                self.prompt_calls = None;
                self.question_shown = Some((question.id, state));
            }
        }
        self.restore_input_focus();
        self.redraw = true;
    }

    /// Rows the prompt on screen wants at `width`.
    fn prompt_desired_height(&self, width: u16) -> u16 {
        if self.question_active() {
            self.question_prompt.desired_height(width)
        } else {
            self.permission_prompt.desired_height(width)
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
        if self.send_agent_command_or_error(command) {
            self.prompt_queue.mark_sent(id);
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

    fn prompt_key(&mut self, key: tuirealm::event::KeyEvent) {
        // The key was routed here when its tick began. If an earlier key of the same tick moved
        // the keyboard, it belongs to whoever has it now.
        if self.app.focus() != Some(&self.prompt_focus_id()) {
            self.forward_key_to_focus(key);
            return;
        }
        if is_focus_prompt_key(&key) {
            self.toggle_prompt_focus();
            return;
        }
        let event = if self.question_active() {
            self.question_prompt.on_key(&key)
        } else {
            self.permission_prompt.on_key(&key)
        };
        match event {
            Some(PromptEvent::Msg(msg)) => self.update(msg),
            // A key the prompt does not bind is meant for the composer: hand over the keyboard
            // and type it there, so nothing typed afterwards can answer the prompt.
            Some(PromptEvent::TypeThrough) => {
                // Over the Permissions page or the inspector the composer is not on screen, and
                // handing the key to what is would turn it into a command there.
                if self.permissions_open || self.agents.is_inspecting() {
                    self.redraw = true;
                    return;
                }
                self.set_prompt_focus(false);
                self.forward_key_to_focus(key);
            }
            None => {}
        }
        self.redraw = true;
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
        self.set_prompt_focus(self.app.focus() != Some(&self.prompt_focus_id()));
    }

    fn set_prompt_focus(&mut self, focused: bool) {
        if focused && self.active_picker.is_some() {
            self.close_picker();
        }
        self.prompt_focused = focused;
        self.restore_input_focus();
        self.redraw = true;
    }

    /// What the permissions panel shows: the startup Default and Config rules, and the Session
    /// rules of the root session as last reported by the agent.
    fn permissions_data(&self) -> PermissionsData {
        let overview = &self.selection_metadata.permissions;
        PermissionsData {
            defaults: overview.defaults.clone(),
            config: overview.config.clone(),
            config_path: overview.config_path.display().to_string(),
            read_roots: overview
                .read_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
            session: self
                .latest_session
                .as_ref()
                .map(|session| session.shell_rules().iter().cloned().collect())
                .unwrap_or_default(),
        }
    }

    fn refresh_permissions_panel(&mut self) {
        if !self.permissions_open {
            return;
        }
        if let Ok(data) = serde_json::to_string(&self.permissions_data()) {
            let _ = self.app.attr(
                &Id::Permissions,
                Attribute::Custom(PERMISSIONS_DATA_ATTR),
                AttrValue::String(data),
            );
        }
        self.redraw = true;
    }

    fn open_permissions(&mut self) {
        if self.permissions_open || self.awaiting.is_some() {
            return;
        }
        self.close_picker();
        if let Err(error) = self.app.mount(
            Id::Permissions,
            Box::new(PermissionsPanel::new()),
            Vec::new(),
        ) {
            self.turn = TurnSummary::Error(error.to_string());
            self.refresh_status();
            return;
        }
        self.permissions_open = true;
        let _ = self.app.attr(
            &Id::Permissions,
            Attribute::Custom(PERMISSIONS_THEME_ATTR),
            AttrValue::String(self.theme_name.clone()),
        );
        self.refresh_permissions_panel();
        self.restore_input_focus();
        self.redraw = true;
    }

    fn close_permissions(&mut self) {
        if !self.permissions_open {
            return;
        }
        self.permissions_open = false;
        let _ = self.app.umount(&Id::Permissions);
        self.restore_input_focus();
        self.redraw = true;
    }

    fn inspect_key(&mut self, key: tuirealm::event::KeyEvent) {
        if is_focus_prompt_key(&key) {
            self.toggle_prompt_focus();
            return;
        }
        match self.agents.inspect_key(key) {
            InspectAction::None => {}
            InspectAction::Close => {
                let _ = self.app.active(&Id::Composer);
            }
            InspectAction::Cancel(session_id) => {
                self.send_agent_command_or_error(Command::SessionCommand {
                    session_id,
                    command: Box::new(Command::Cancel),
                });
            }
        }
        self.redraw = true;
    }

    fn view_inspector(&mut self) -> io::Result<()> {
        use ratatui::widgets::Paragraph;
        let prompt_active = self.prompt_active();
        let question_active = self.question_active();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        let (width, height) = terminal.size()?;
        let Some((title, body)) =
            self.agents
                .inspector_frame(width, height, &self.theme, self.status_tick)
        else {
            return Ok(());
        };
        let body_height = height.saturating_sub(2);
        let permission = &mut self.permission_prompt;
        let question = &mut self.question_prompt;
        terminal.draw_with_height(height, |frame| {
            let area = frame.area();
            frame.render_widget(
                Paragraph::new(title),
                Rect::new(area.x, area.y, area.width, area.height.min(1)),
            );
            frame.render_widget(
                Paragraph::new(body),
                Rect::new(area.x, area.y.saturating_add(1), area.width, body_height),
            );
            if area.height > 1 {
                frame.render_widget(
                    Paragraph::new("↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent"),
                    Rect::new(area.x, area.bottom() - 1, area.width, 1),
                );
            }
            if prompt_active {
                let wanted = if question_active {
                    question.desired_height(area.width)
                } else {
                    permission.desired_height(area.width)
                };
                let rows = wanted.min(area.height / 2);
                let at = Rect::new(area.x, area.bottom().saturating_sub(rows), area.width, rows);
                if question_active {
                    question.view(frame, at);
                } else {
                    permission.view(frame, at);
                }
            }
        })?;
        self.redraw = false;
        Ok(())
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
        self.redraw = true;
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
        if self.prompt_active() && self.app.focus() == Some(&self.prompt_focus_id()) {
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
            PickerKind::Modes => mode_catalog(
                &self.selection_metadata.modes,
                &self.selection_metadata.current_mode,
            ),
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
        self.redraw = true;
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
                    let _ = tx.send(UiMsg::FileReferenceSearchFinished { generation, files });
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
        self.redraw = true;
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
        self.restore_input_focus();
        self.cursor_visible = true;
        self.cursor_tick = 0;
        self.refresh_cursor_style();
        self.redraw = true;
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
            self.redraw = true;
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
            self.redraw = true;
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
            self.redraw = true;
            return;
        }

        if let Some(picker) = self.picker_mut() {
            picker.append_query(ch);
        }
        self.show_command_preview(CommandPreview::Query);
        self.redraw = true;
    }

    fn picker_backspace(&mut self) {
        if let Some(ActivePicker::Commands(command)) = &self.active_picker
            && command.state.query().is_empty()
        {
            // Backspacing past the `/` cancels like Escape and restores the draft.
            self.close_picker();
            self.redraw = true;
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
            self.redraw = true;
            return;
        }

        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.pop_query();
        }
        self.show_command_preview(CommandPreview::Query);
        self.redraw = true;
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
        self.redraw = true;
    }

    fn picker_move_next(&mut self) {
        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_next();
        }
        self.show_command_preview(CommandPreview::Selection);
        self.redraw = true;
    }

    fn picker_move_previous(&mut self) {
        if let Some(picker) = self.picker_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_previous();
        }
        self.show_command_preview(CommandPreview::Selection);
        self.redraw = true;
    }

    fn picker_select(&mut self) {
        if self.awaiting.is_some() {
            return;
        }
        if matches!(self.active_picker, Some(ActivePicker::ProviderPicker(_))) {
            self.provider_switch_select();
            self.redraw = true;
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
                    let _ = self.app.active(&Id::AgentInspector);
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
                if self.send_agent_command_or_error(Command::SetMode(mode)) {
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
        self.redraw = true;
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
        self.redraw = true;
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
                        self.set_turn(TurnSummary::Error(format!(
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
        if self.send_agent_command_or_error(Command::SetModel(model_id.clone())) {
            self.pending_model = same_provider.then_some(model_id);
            self.refresh_status();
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
            .position(|mode| mode.id == self.selection_metadata.current_mode);
        let next_index =
            current_index.map_or(0, |index| (index + 1) % self.selection_metadata.modes.len());
        let next_mode = self.selection_metadata.modes[next_index].id.clone();

        self.send_agent_command_or_error(Command::SetMode(next_mode));
        self.redraw = true;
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

    fn refresh_themed_components(&mut self) {
        let theme_name = self.current_theme_name().to_string();
        self.permission_prompt.set_theme(self.theme.clone());
        self.question_prompt.set_theme(self.theme.clone());
        let _ = self.app.attr(
            &Id::Permissions,
            Attribute::Custom(PERMISSIONS_THEME_ATTR),
            AttrValue::String(theme_name.clone()),
        );
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(COMPOSER_THEME_ATTR),
            AttrValue::String(theme_name),
        );
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Style,
            AttrValue::Style(self.theme.secondary),
        );
        let _ = self.app.attr(
            &Id::ModeLine,
            Attribute::Style,
            AttrValue::Style(self.theme.secondary),
        );
        let _ = self.app.attr(
            &Id::Stream,
            Attribute::Style,
            AttrValue::Style(self.theme.primary_bold),
        );
        self.refresh_cursor_style();
        self.refresh_status();
        self.refresh_mode_line();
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

    /// The Model ID the Status Bar shows.
    fn status_model(&self) -> String {
        match (&self.pending_model, &self.latest_session) {
            (Some(model), _) => model.to_string(),
            (None, Some(session)) => session.settings().model.to_string(),
            (None, None) => self.selection_metadata.current_model.clone(),
        }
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

    fn tick(&mut self) {
        self.cursor_tick = self.cursor_tick.wrapping_add(1);
        if self.cursor_tick.is_multiple_of(2) {
            self.cursor_visible = !self.cursor_visible;
            self.refresh_cursor_style();
        }
        self.status_tick = self.status_tick.wrapping_add(1);
        if matches!(self.activity(), Activity::Awaiting | Activity::Streaming)
            && self.status_tick.is_multiple_of(2)
            && self.latest_session_needs_tick_reprojection()
        {
            self.replan_latest_session();
        }
        self.refresh_activity();
        if self.exit.expire(self.now()) {
            self.refresh_mode_line();
        }
        self.redraw = true;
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
        self.replan_latest_session();
        self.redraw = true;
    }

    fn interrupt(&mut self, source: InterruptSource) {
        // An interrupt that comes from the composer is the composer's own: it never denies or
        // cancels through a prompt the user has not taken the keyboard for.
        let prompt_has_keyboard =
            self.prompt_active() && self.app.focus() == Some(&self.prompt_focus_id());
        if self.prompt_active() && !prompt_has_keyboard {
            if !self.composer_text().is_empty() {
                self.clear_composer();
                self.disarm_exit();
            }
            self.redraw = true;
            return;
        }
        // A prompt that has the keyboard but was never drawn did not get this key on purpose: it
        // meant what the composer's interrupt means, so it neither denies nor declines anything.
        let prompt_decides = prompt_has_keyboard && self.prompt_drawn();
        // Every call of a child is already decided and its decisions are on their way: a
        // repeated Esc must neither send them again nor fall through and cancel the root's turn.
        if prompt_decides
            && let Some(head) = self.prompt_queue.head()
            && matches!(head.owner, Owner::Child(_))
            && head.has_sent()
            && !head
                .calls
                .iter()
                .any(|(_, state)| *state == ItemState::Open)
        {
            self.redraw = true;
            return;
        }
        if prompt_decides && let Some((owner, calls)) = self.prompt_calls.clone() {
            match owner {
                Owner::Root(_) => {
                    self.send_agent_command_or_error(Self::scoped_to(owner, Command::Cancel));
                    self.redraw = true;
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
                    self.refresh_activity();
                    self.refresh_status();
                    self.redraw = true;
                    return;
                }
            }
        }
        let has_active_work = self.awaiting.is_some()
            || self.latest_session.as_ref().is_some_and(|session| {
                matches!(
                    Self::turn_from_session(session),
                    TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
                )
            })
            || matches!(
                self.turn,
                TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
            );
        if has_active_work && !self.agent_disconnected {
            if self.command_sink.is_some() && !self.send_agent_command_or_error(Command::Cancel) {
                self.redraw = true;
                return;
            }
            self.set_turn(TurnSummary::Interrupted);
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
                self.refresh_mode_line();
            }
        }
        self.redraw = true;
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
        self.view()?;

        while !self.quit {
            if self
                .external_quit
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                self.quit = true;
                break;
            }
            self.observe_agent();
            self.drain_background_messages();
            let messages = self
                .app
                .tick(Self::poll_strategy(self.prompt_active()))
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.process_realm_messages(messages);

            if self.redraw {
                self.view()?;
            }
        }

        Ok(())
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
            self.current_stream_width(),
            self.status_tick,
        );
        let flush_until = rendered.stable_line_count.min(rendered.lines.len());
        let committed = self.projection.committed_line_count.min(flush_until);
        if committed >= flush_until {
            return;
        }

        let lines = rendered.lines[committed..flush_until].to_vec();
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };

        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to flush stable output into terminal history");
            return;
        }

        self.projection.committed_line_count = flush_until;
    }

    pub fn view(&mut self) -> io::Result<()> {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_inspection(self.agents.is_inspecting())?;
        }
        if self.agents.is_inspecting() {
            return self.view_inspector();
        }
        // Width, composer and picker changes can alter both wrapping and the
        // available live area even without a new Agent snapshot.
        self.replan_latest_session();
        let question_active = self.question_active();
        let prompt_active = self.prompt_active();
        let prompt_rows_wanted = if prompt_active {
            self.terminal
                .as_ref()
                .and_then(|terminal| terminal.size().ok())
                .map_or(0, |(width, _)| self.prompt_desired_height(width))
        } else {
            0
        };
        let prompt_rows = prompt_rows_wanted.min(PROMPT_MAX_HEIGHT);
        let picker = self.picker().cloned();
        let modal = self.modal_open();
        let theme = self.theme.clone();
        let Some(terminal) = self.terminal.as_ref() else {
            return Ok(());
        };

        let terminal_size = terminal.size().unwrap_or((24, 24));
        let terminal_height = terminal_size.1;
        let metrics =
            self.todo_layout_metrics(terminal_size.0, terminal_height, self.stream_line_count);
        let todos: Vec<_> = self
            .latest_session
            .as_ref()
            .map(|session| session.todos().iter().cloned().collect())
            .unwrap_or_default();
        let todo_lines = self
            .todo_view
            .lines(&todos, terminal_size.0, metrics.todo_height, &theme);
        let permissions_open = self.permissions_open;
        // A permission prompt squeezed below a usable height cannot show the command it asks
        // about, so it takes the whole frame and the command can be read. A question only
        // needs its first line, so it stays in its band. While the composer keeps the keyboard
        // the composer stays on screen, so keys never land in a widget the user cannot see.
        let prompt_fills_frame = self.approval_active()
            && self.app.focus() == Some(&self.prompt_focus_id())
            && !permissions_open
            && metrics.prompt_height < PROMPT_MIN_ROWS.min(prompt_rows_wanted);
        let viewport_height = if permissions_open || prompt_fills_frame {
            terminal_height
        } else {
            metrics.viewport_height
        };

        let agent_lines = self.agent_viewport_lines(terminal_size.0, metrics.agents_height);
        let app = &mut self.app;
        let permission = &mut self.permission_prompt;
        let question = &mut self.question_prompt;
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        terminal.draw_with_height(viewport_height, |frame| {
            if prompt_fills_frame {
                if question_active {
                    question.view(frame, frame.area());
                } else {
                    permission.view(frame, frame.area());
                }
                return;
            }
            if permissions_open {
                let area = frame.area();
                let rows = prompt_rows.min(area.height / 2);
                let page = Rect::new(area.x, area.y, area.width, area.height - rows);
                let bottom = Rect::new(area.x, area.bottom() - rows, area.width, rows);
                app.view(&Id::Permissions, frame, page);
                if rows > 0 {
                    if question_active {
                        question.view(frame, bottom);
                    } else {
                        permission.view(frame, bottom);
                    }
                }
                return;
            }
            let areas = Self::layout_areas(frame.area(), metrics);

            app.view(&Id::Stream, frame, areas.stream);
            app.view(&Id::Activity, frame, areas.activity);
            frame.render_widget(ratatui::widgets::Paragraph::new(todo_lines), areas.todos);
            frame.render_widget(ratatui::widgets::Paragraph::new(agent_lines), areas.agents);
            if question_active {
                question.view(frame, areas.prompt);
            } else if prompt_active {
                permission.view(frame, areas.prompt);
            }
            if !modal {
                app.view(&Id::Composer, frame, areas.composer);
            }
            if let Some(picker) = picker.as_ref() {
                if modal {
                    render_modal(frame, areas.status, picker, &theme);
                } else {
                    render_picker_inline(frame, areas.status, picker, &theme);
                }
            } else {
                app.view(&Id::Status, frame, areas.status);
            }
            app.view(&Id::ModeLine, frame, areas.mode_line);
        })?;
        self.redraw = false;
        Ok(())
    }

    fn todo_layout_metrics(
        &self,
        width: u16,
        height: u16,
        stream_line_count: usize,
    ) -> LayoutMetrics {
        let todos: Vec<_> = self
            .latest_session
            .as_ref()
            .map(|session| session.todos().iter().cloned().collect())
            .unwrap_or_default();
        let base = Self::layout_metrics(
            self.composer_line_count,
            stream_line_count,
            height,
            self.activity_visible(),
            self.active_picker.as_ref(),
            self.todo_view.desired_height(&todos, width),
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
        let prompt_height = if self.prompt_active() {
            self.prompt_desired_height(width)
                .min(PROMPT_MAX_HEIGHT)
                .min(available.saturating_sub(MIN_STREAM_HEIGHT))
        } else {
            0
        };
        let agents_height = u16::try_from(
            self.agent_viewport_lines(width, available.saturating_sub(prompt_height) / 2)
                .len(),
        )
        .unwrap_or(0);
        let mut metrics = Self::layout_metrics(
            self.composer_line_count,
            stream_line_count,
            height.saturating_sub(agents_height + prompt_height),
            self.activity_visible(),
            self.active_picker.as_ref(),
            self.todo_view.desired_height(&todos, width),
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

    fn agent_viewport_lines(&self, width: u16, height: u16) -> Vec<ratatui::text::Line<'static>> {
        if self.latest_session.is_none() {
            return Vec::new();
        }
        self.agents
            .viewport_lines(&self.theme, self.status_tick, width, height)
    }

    fn activity_visible(&self) -> bool {
        matches!(self.activity(), Activity::Interrupted | Activity::Error)
            || (!self.agent_disconnected
                && (self.is_materializing()
                    || matches!(self.activity(), Activity::Awaiting | Activity::Streaming)))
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
/// published Session carries the revision the UI gates on.
#[cfg(test)]
struct TestPublisher {
    live: crate::agent::live_session::LiveSession,
    view: SessionView,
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
        self.view.get_or_insert(view);
    }

    /// The Agent goes away: its Live Session is dropped, so the view reports itself closed.
    fn disconnect_agent(&mut self) {
        let publisher = self.publisher.take().expect("test model has a publisher");
        self.view.get_or_insert(publisher.view.clone());
    }

    /// The root lists a new version of a child's Session in its published live state.
    pub(crate) fn publish_child(&mut self, child: Session) {
        self.update_published(|root| root.live_mut().put_child(child));
    }

    /// Changes the published Session in place, as the Agent's `LiveSession::update` does, and
    /// applies it.
    pub(crate) fn update_published(&mut self, f: impl FnOnce(&mut Session)) {
        self.update_published_unsynced(f);
        self.sync_session();
    }

    /// Like `update_published`, without letting the UI observe the change yet.
    fn update_published_unsynced(&mut self, f: impl FnOnce(&mut Session)) {
        let publisher = self.publisher.as_mut().expect("test model has a publisher");
        publisher.live.update(f);
        let view = publisher.view.clone();
        self.view.get_or_insert(view);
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
        self.sync_session();
    }
}

#[cfg(test)]
mod tests;
