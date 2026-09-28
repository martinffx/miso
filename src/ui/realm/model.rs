use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use crate::agent::protocol::{
    AgentEvent, ApprovalBatch, ApprovalCall, ApprovalDecision, Command, FileReferenceFailureReason,
};
use crate::agent::protocol::{QuestionEvent, QuestionId, QuestionResponse};
use crate::agent::shell::ShellOutputChunk;
use crate::agent::types::{
    Item, ReasoningItemStatus, RestoredUserTurn, Session, SessionKind, ToolItemStatus, Turn,
    UserMessage, UserTurnStatus,
};
use crate::ui::realm::agent_events::{AgentEventReceiver, AgentEventSource};
use crate::ui::realm::components::composer::{COMPOSER_LOCKED_ATTR, COMPOSER_TEXT_ATTR};
use crate::ui::realm::components::question::{
    QUESTION_ERROR_ATTR, QUESTION_THEME_ATTR, QuestionPanel,
};
use crate::ui::realm::components::{
    APPROVAL_SURFACE_ATTR, APPROVAL_THEME_ATTR, ApprovalSurface, COMPOSER_CMD_CLEAR,
    COMPOSER_CMD_FILE_PICKER_ACTIVE, COMPOSER_CMD_PICKER_ACTIVE, COMPOSER_CMD_PICKER_INACTIVE,
    COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR, COMPOSER_THEME_ATTR, Composer, GlobalEvents,
    StatusLine, StreamView,
};
use crate::ui::realm::file_reference::{
    FileReference, FileReferenceSearchOptions, discover_file_references_with_git_timeout_until,
    rank_file_references,
};
use crate::ui::realm::projection::{
    plan_line_commit, render_session_lines_with_live_shell_output,
    render_session_lines_with_style_and_tick,
};
use crate::ui::realm::slash::{
    ModeCatalogEntry, PickerItem, PickerKind, PickerState, SlashOutcome, dispatch, mode_catalog,
    model_catalog, render_picker_inline, theme_catalog,
};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::{
    AgentCommandSink, Id, RealmApp, RenderProjection, TurnSummary, UiMsg,
};
use crate::ui::theme::UiTheme;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::Style;
use ratatui::text::Text;
use tui_realm_textarea::TEXTAREA_CURSOR_STYLE;
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute};
use tuirealm::subscription::{EventClause, Sub, SubClause};

const MIN_STREAM_HEIGHT: u16 = 1;
const STREAM_COMPOSER_GAP_HEIGHT: u16 = 1;
const ACTIVITY_HEIGHT: u16 = 1;
const STATUS_HEIGHT: u16 = 1;
const COMPOSER_BORDER_HEIGHT: u16 = 2;
const MIN_COMPOSER_HEIGHT: u16 = COMPOSER_BORDER_HEIGHT + 1;
const MAX_PICKER_STATUS_HEIGHT: u16 = 10;
const AGENT_COMMAND_CHANNEL_CLOSED_ERROR: &str = "agent command channel closed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutMetrics {
    viewport_height: u16,
    stream_height: u16,
    stream_composer_gap_height: u16,
    activity_height: u16,
    todo_height: u16,
    agents_height: u16,
    composer_height: u16,
    status_height: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutAreas {
    stream: ratatui::layout::Rect,
    activity: ratatui::layout::Rect,
    todos: ratatui::layout::Rect,
    agents: ratatui::layout::Rect,
    composer: ratatui::layout::Rect,
    status: ratatui::layout::Rect,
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
fn session_needs_tick_reprojection(session: &Session) -> bool {
    session.turns().iter().any(|turn| match turn {
        crate::agent::types::Turn::Assistant(assistant) => assistant.items.iter().any(|item| {
            matches!(
                item,
                Item::Reasoning(thinking) if thinking.status == ReasoningItemStatus::Running
            )
        }),
        crate::agent::types::Turn::User(_)
        | crate::agent::types::Turn::DelegatedResult(_)
        | crate::agent::types::Turn::Summary(_) => false,
    })
}

pub struct Model<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    latest_session: Option<Session>,
    hidden_agents: HashSet<uuid::Uuid>,
    // Keep observed completions visible until their durable parent attribution arrives.
    pending_agent_results: HashSet<uuid::Uuid>,
    pub(crate) child_sessions: std::collections::HashMap<uuid::Uuid, Session>,
    pub(crate) child_progress: std::collections::HashMap<
        uuid::Uuid,
        std::collections::HashMap<uuid::Uuid, crate::tool::context::ToolProgress>,
    >,
    pub(crate) child_errors: std::collections::HashMap<uuid::Uuid, String>,
    // Assigned once, the first time a child id is seen, so agents display in launch order
    // rather than by their (effectively random) UUID.
    agent_launch_order: std::collections::HashMap<uuid::Uuid, u64>,
    next_agent_launch_sequence: u64,
    // RefCell: agent_viewport_lines is called from both &mut self (view()) and
    // &self (todo_layout_metrics, itself called from &self and &mut self paths)
    // contexts; a cache write must work from either.
    child_render_cache: std::cell::RefCell<std::collections::HashMap<uuid::Uuid, ChildRenderCache>>,
    approval_queue: std::collections::VecDeque<(uuid::Uuid, ApprovalBatch)>,
    approval_owner: Option<uuid::Uuid>,
    approval_return_focus: Option<Id>,
    todo_view: crate::ui::realm::components::todos::TodoView,
    pending_submission: Option<uuid::Uuid>,
    agent_disconnected: bool,
    buffered_restorations: Vec<(uuid::Uuid, Vec<RestoredUserTurn>)>,
    inserted_restorations: HashSet<(uuid::Uuid, uuid::Uuid)>,
    projection: RenderProjection,
    committed_snapshot: Option<(Session, u16)>,
    render_cache: Option<SessionRenderCache>,
    #[cfg(test)]
    projection_builds: usize,
    stream_line_count: usize,
    turn: TurnSummary,
    status_tick: usize,
    cursor_tick: usize,
    cursor_visible: bool,
    composer_line_count: usize,
    last_interrupt: Option<Instant>,
    quit: bool,
    redraw: bool,
    theme: UiTheme,
    theme_name: String,
    selection_metadata: StartupSelectionMetadata,
    pending_model: Option<String>,
    picker: Option<PickerState>,
    inspector: Option<super::agents::Inspector>,
    file_references: Vec<FileReference>,
    agent_catalog: Option<Arc<crate::agent::definitions::AgentCatalog>>,
    file_reference_search_generation: u64,
    active_file_reference_search_generation: Arc<AtomicU64>,
    file_reference_search_state: Arc<Mutex<FileReferenceSearchState>>,
    background_tx: tokio::sync::mpsc::UnboundedSender<UiMsg>,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    spawn_file_reference_search: bool,
    startup_banner_inserted: bool,
    approval_confirmed: bool,
    approval_batch: Option<ApprovalBatch>,
    active_question: Option<QuestionId>,
    question_submitted: bool,
    shell_output: std::collections::HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
    shell_output_projection_dirty: bool,
}

struct SessionRenderCache {
    width: u16,
    theme: UiTheme,
    thinking_tick: usize,
    rendered: Arc<crate::ui::realm::projection::RenderedSession>,
}

/// One child's rendered transcript, reused across the several calls per frame
/// that need only its tail; invalidated explicitly wherever that child's
/// session or progress actually changes, rather than compared for staleness
/// on every read.
struct ChildRenderCache {
    width: u16,
    thinking_tick: usize,
    lines: Arc<Vec<ratatui::text::Line<'static>>>,
}

struct ModelOpts<T = RealmTerminal> {
    command_sink: Option<AgentCommandSink>,
    agent_events: Option<AgentEventSource>,
    terminal: Option<T>,
    theme: UiTheme,
    selection_metadata: StartupSelectionMetadata,
}

impl ModelOpts<RealmTerminal> {
    fn runtime(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            command_sink: Some(command_sink),
            agent_events: Some(AgentEventSource::new(agent_events)),
            terminal: Some(RealmTerminal::new()?),
            theme,
            selection_metadata,
        })
    }
}

#[cfg(test)]
impl<T> ModelOpts<T> {
    fn test(theme: UiTheme) -> Self {
        Self {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme,
            selection_metadata: StartupSelectionMetadata::default(),
        }
    }

    fn with_terminal(mut self, terminal: T) -> Self {
        self.terminal = Some(terminal);
        self
    }

    fn with_command_sink(mut self, command_sink: AgentCommandSink) -> Self {
        self.command_sink = Some(command_sink);
        self
    }

    fn with_agent_events(mut self, agent_events: AgentEventSource) -> Self {
        self.agent_events = Some(agent_events);
        self
    }
}

impl Model<RealmTerminal> {
    pub fn new_with_io(
        command_sink: AgentCommandSink,
        agent_events: AgentEventReceiver,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Self::new(ModelOpts::runtime(
            command_sink,
            agent_events,
            theme,
            selection_metadata,
        )?)
    }
}

impl<T: MisoTerminal> Model<T> {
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
            agent_events: opts.agent_events,
            latest_session: None,
            hidden_agents: Default::default(),
            pending_agent_results: Default::default(),
            child_sessions: Default::default(),
            child_progress: Default::default(),
            child_errors: Default::default(),
            agent_launch_order: Default::default(),
            next_agent_launch_sequence: 0,
            child_render_cache: Default::default(),
            approval_queue: Default::default(),
            approval_owner: None,
            approval_return_focus: None,
            todo_view: Default::default(),
            pending_submission: None,
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            projection: RenderProjection::default(),
            committed_snapshot: None,
            render_cache: None,
            #[cfg(test)]
            projection_builds: 0,
            stream_line_count: 0,
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            last_interrupt: None,
            quit: false,
            redraw: true,
            theme: opts.theme,
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            picker: None,
            inspector: None,
            file_references: Vec::new(),
            agent_catalog: None,
            file_reference_search_generation: 0,
            active_file_reference_search_generation,
            file_reference_search_state,
            background_tx,
            background_rx,
            spawn_file_reference_search: true,
            startup_banner_inserted: false,
            approval_confirmed: false,
            approval_batch: None,
            active_question: None,
            question_submitted: false,
            shell_output: std::collections::HashMap::new(),
            shell_output_projection_dirty: false,
        };
        model.refresh_themed_components();
        Ok(model)
    }

    #[cfg(test)]
    fn new_test(opts: ModelOpts<T>) -> ApplicationResult<Self> {
        let theme_name = theme_name_for(&opts.theme, &opts.selection_metadata.current_theme);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let active_file_reference_search_generation = Arc::new(AtomicU64::new(0));
        let file_reference_search_state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        let mut model = Self {
            app: Self::validation_app()?,
            terminal: opts.terminal,
            command_sink: opts.command_sink,
            agent_events: opts.agent_events,
            latest_session: None,
            hidden_agents: Default::default(),
            pending_agent_results: Default::default(),
            child_sessions: Default::default(),
            child_progress: Default::default(),
            child_errors: Default::default(),
            agent_launch_order: Default::default(),
            next_agent_launch_sequence: 0,
            child_render_cache: Default::default(),
            approval_queue: Default::default(),
            approval_owner: None,
            approval_return_focus: None,
            todo_view: Default::default(),
            pending_submission: None,
            agent_disconnected: false,
            buffered_restorations: Vec::new(),
            inserted_restorations: HashSet::new(),
            projection: RenderProjection::default(),
            committed_snapshot: None,
            render_cache: None,
            #[cfg(test)]
            projection_builds: 0,
            stream_line_count: 0,
            turn: TurnSummary::Idle,
            status_tick: 0,
            cursor_tick: 0,
            cursor_visible: true,
            composer_line_count: 1,
            last_interrupt: None,
            quit: false,
            redraw: true,
            theme: opts.theme,
            theme_name,
            selection_metadata: opts.selection_metadata,
            pending_model: None,
            picker: None,
            inspector: None,
            file_references: Vec::new(),
            agent_catalog: None,
            file_reference_search_generation: 0,
            active_file_reference_search_generation,
            file_reference_search_state,
            background_tx,
            background_rx,
            spawn_file_reference_search: false,
            startup_banner_inserted: false,
            approval_confirmed: false,
            approval_batch: None,
            active_question: None,
            question_submitted: false,
            shell_output: std::collections::HashMap::new(),
            shell_output_projection_dirty: false,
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
        listener_cfg: EventListenerCfg<AgentEvent>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), Vec::new())?;
        app.mount(Id::Approval, Box::new(ApprovalSurface::new()), Vec::new())?;
        app.mount(Id::Stream, Box::new(StreamView::new()), Vec::new())?;
        app.mount(Id::Activity, Box::new(StatusLine::new("")), Vec::new())?;
        app.mount(Id::Status, Box::new(StatusLine::new("")), Vec::new())?;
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

    fn global_event_subscriptions() -> Vec<Sub<Id, AgentEvent>> {
        vec![
            Sub::new(EventClause::Tick, SubClause::Always),
            Sub::new(EventClause::WindowResize, SubClause::Always),
        ]
    }

    fn event_listener_config() -> EventListenerCfg<AgentEvent> {
        // Agent events are drained through the model loop bridge; tui-realm owns
        // terminal input and ticks here, without the old custom input task.
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(Duration::from_millis(250))
    }

    fn poll_strategy() -> PollStrategy {
        PollStrategy::Once(Duration::from_millis(16))
    }

    fn activity_text(&self) -> String {
        if self.agent_disconnected {
            return String::new();
        }
        if self.is_materializing() {
            return "Reading files...".into();
        }
        match &self.turn {
            TurnSummary::Streaming => {
                crate::ui::realm::thinking_indicator::live_activity_status(self.status_tick)
            }
            TurnSummary::AwaitingToolResponse => "awaiting tool response".to_string(),
            TurnSummary::Idle | TurnSummary::Interrupted | TurnSummary::Error(_) => String::new(),
        }
    }

    fn status_text(&self) -> String {
        match &self.turn {
            TurnSummary::Idle | TurnSummary::Streaming => String::new(),
            TurnSummary::AwaitingToolResponse => String::new(),
            TurnSummary::Interrupted => "interrupted".to_string(),
            TurnSummary::Error(err) => {
                format!("error: {}", SafeText::from_raw(err).as_str())
            }
        }
    }

    fn turn_from_session(session: &Session) -> TurnSummary {
        if session.is_in_flight()
            || session.has_pending_user_turn()
            || session.has_submitting_user_turn()
            || session.turns.iter().any(|turn| matches!(turn, Turn::User(user) if matches!(user.status, UserTurnStatus::Materializing | UserTurnStatus::Ready)))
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
        let _ = self.app.attr(
            &Id::Status,
            Attribute::Content,
            AttrValue::String(self.status_text()),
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
        self.composer_line_count = 1;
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
            self.turn = TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.to_string());
            self.refresh_activity();
            self.refresh_status();
            self.redraw = true;
        }
        sent
    }

    pub fn drain_agent_events(&mut self) -> usize {
        let drain = self
            .agent_events
            .as_mut()
            .map(AgentEventSource::drain_ready)
            .unwrap_or_default();
        let drained = drain.events.len();

        // Agent events enter through the model loop bridge for now. tui-realm
        // user events remain the app-facing shape via UiMsg::Agent.
        for event in drain.events {
            self.update(UiMsg::Agent(event));
        }

        if drain.disconnected {
            self.agent_events = None;
            self.agent_disconnected = true;
            self.finish_submission(false);
            if self.active_question.is_some() {
                self.question_error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.to_string());
            }
            if self.composer_text().is_empty() && self.active_question.is_none() {
                self.quit = true;
            } else {
                if !matches!(self.turn, TurnSummary::Error(_)) {
                    self.turn = TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into());
                }
                self.refresh_activity();
                self.refresh_status();
            }
        }

        drained
    }

    pub(crate) fn apply_session_snapshot(&mut self, session: Session) {
        let is_new_session = self
            .latest_session
            .as_ref()
            .is_some_and(|latest| latest.id() != session.id());

        let completed_todos = |session: &Session| {
            session.turns().iter().filter_map(|turn| match turn {
                Turn::Assistant(assistant) => Some(assistant.items()),
                _ => None,
            }).flatten().filter(|item| matches!(item,
                Item::Tool(tool) if tool.name() == "todo" && tool.status() == ToolItemStatus::Completed
            )).count()
        };
        if is_new_session || session.todos().is_empty() {
            self.todo_view = Default::default();
        } else if self.latest_session.as_ref().is_none_or(|latest| {
            latest.todos() != session.todos()
                || completed_todos(latest) != completed_todos(&session)
        }) {
            self.todo_view.scroll = 0;
        }

        if is_new_session {
            let was_inspecting = self.inspector.take().is_some();
            self.child_sessions.clear();
            self.hidden_agents.clear();
            self.pending_agent_results.clear();
            self.child_progress.clear();
            self.child_errors.clear();
            self.child_render_cache.borrow_mut().clear();
            self.approval_queue.clear();
            self.approval_owner = None;
            self.approval_batch = None;
            self.refresh_approval_surface();
            if was_inspecting {
                let _ = self.app.active(&Id::Composer);
            }
            self.clear_question();
            self.projection = RenderProjection::default();
            self.committed_snapshot = None;
            let _ = self.app.attr(
                &Id::Stream,
                Attribute::Content,
                AttrValue::Text(Text::default()),
            );
        }

        if self
            .pending_model
            .as_deref()
            .is_some_and(|model| model == session.settings.model)
        {
            self.pending_model = None;
        }
        for turn in session.turns() {
            if let Turn::DelegatedResult(delegated) = turn {
                let result = delegated.attribution();
                self.pending_agent_results.remove(&result.child_session_id);
                // The durable result can beat the final scoped snapshot. Retain its
                // terminal state even if a later root compaction removes the turn.
                if let Some(child) = self.child_sessions.get_mut(&result.child_session_id)
                    && let Some(delegation) = child.delegation_mut()
                {
                    delegation.outcome = Some(result.outcome.clone());
                }
            }
        }
        self.latest_session = Some(session.clone());
        self.refresh_agent_picker();
        self.shell_output.retain(|tool_item_id, _| {
            session.turns().iter().any(|turn| matches!(turn,
                Turn::Assistant(assistant) if assistant.items.iter().any(|item| matches!(item,
                    Item::Tool(tool) if tool.id() == *tool_item_id && tool.status == ToolItemStatus::Running
                ))
            ))
        });
        self.replan_session(&session);
        self.shell_output_projection_dirty = false;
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
        if self.shell_output_projection_dirty
            || self.render_cache.as_ref().is_none_or(|cache| {
                cache.width != width
                    || cache.theme != self.theme
                    || cache.thinking_tick != thinking_tick
            })
        {
            #[cfg(test)]
            {
                self.projection_builds += 1;
            }
            self.render_cache = Some(SessionRenderCache {
                width,
                theme: self.theme.clone(),
                thinking_tick,
                rendered: Arc::new(render_session_lines_with_live_shell_output(
                    session,
                    &self.theme,
                    width,
                    thinking_tick,
                    &self.shell_output,
                )),
            });
        }
        let rendered = Arc::clone(&self.render_cache.as_ref().unwrap().rendered);
        self.apply_rendered_session(&rendered);
        self.shell_output_projection_dirty = false;
    }

    fn latest_session_needs_tick_reprojection(&self) -> bool {
        self.latest_session
            .as_ref()
            .is_some_and(session_needs_tick_reprojection)
    }

    fn replan_session(&mut self, session: &Session) {
        #[cfg(test)]
        {
            self.projection_builds += 1;
        }
        let width = self.current_stream_width();
        let thinking_tick = if self.latest_session_needs_tick_reprojection() {
            self.status_tick
        } else {
            0
        };
        let rendered = Arc::new(render_session_lines_with_live_shell_output(
            session,
            &self.theme,
            width,
            thinking_tick,
            &self.shell_output,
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
        if self.inspector.is_some() {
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
        if let Some((snapshot, previous_width)) = &self.committed_snapshot
            && *previous_width != width
        {
            // Recompute the same committed logical prefix at the new width;
            // old physical line counts would duplicate history after resize.
            self.projection.committed_line_count = render_session_lines_with_style_and_tick(
                snapshot,
                &self.theme,
                width,
                self.status_tick,
            )
            .stable_line_count;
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
                || self.committed_snapshot.is_none()
            {
                self.committed_snapshot =
                    self.latest_session.clone().map(|session| (session, width));
            } else if let Some((_, previous_width)) = self.committed_snapshot.as_mut() {
                *previous_width = width;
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
                if self.active_question.is_none()
                    && !self.approval_active()
                    && self.picker.is_none()
                    && self
                        .latest_session
                        .as_ref()
                        .is_some_and(|session| !session.todos().is_empty())
                {
                    self.todo_view.full = !self.todo_view.full;
                    self.todo_view.scroll = 0;
                    self.redraw = true;
                }
            }
            UiMsg::PageTodos(down) => {
                if self.todo_view.full
                    && self.active_question.is_none()
                    && !self.approval_active()
                    && self.picker.is_none()
                {
                    let (width, height) = self
                        .terminal
                        .as_ref()
                        .and_then(|terminal| terminal.size().ok())
                        .unwrap_or((80, 24));
                    let metrics = self.todo_layout_metrics(width, height, self.stream_line_count);
                    if let Some(session) = &self.latest_session {
                        self.todo_view
                            .page(down, session.todos(), width, metrics.todo_height);
                    }
                    self.redraw = true;
                }
            }
            UiMsg::QuestionReply(response) => self.reply_to_question(response),
            UiMsg::SubmitComposer(text) => self.submit_composer(text),
            UiMsg::ApprovalDecide(index, approved) => self.decide_approval(index, approved),
            UiMsg::ApprovalConfirm => self.confirm_approvals(),
            UiMsg::Tick => self.tick(),
            UiMsg::ComposerChanged(line_count) => self.composer_changed(line_count),
            UiMsg::OpenPicker(kind) => self.open_picker(kind),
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
            UiMsg::Interrupt => self.interrupt(),
            UiMsg::Agent(AgentEvent::SessionEvent {
                root_session_id,
                session_id,
                event,
            }) => {
                self.apply_owned_event(root_session_id, session_id, *event);
            }
            UiMsg::Agent(AgentEvent::SessionSnapshot(session)) => {
                self.turn = Self::turn_from_session(&session);
                self.apply_session_snapshot(session);
                self.refresh_activity();
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::ToolProgress {
                tool_item_id,
                progress,
            }) => {
                let running_tool = self.latest_session.as_ref().and_then(|session| {
                    session.turns().iter().find_map(|turn| match turn {
                        Turn::Assistant(assistant) => {
                            assistant.items.iter().find_map(|item| match item {
                                Item::Tool(tool)
                                    if tool.id() == tool_item_id
                                        && tool.status == ToolItemStatus::Running =>
                                {
                                    Some(tool)
                                }
                                _ => None,
                            })
                        }
                        _ => None,
                    })
                });
                if let Some(tool) = running_tool {
                    let chunks = (tool.name() == "shell")
                        .then(|| {
                            progress
                                .data
                                .as_ref()
                                .and_then(|data| data.get("chunks"))
                                .and_then(|value| serde_json::from_value(value.clone()).ok())
                        })
                        .flatten()
                        .unwrap_or_else(|| {
                            vec![crate::agent::shell::ShellOutputChunk::Stdout(progress.text)]
                        });
                    self.shell_output.insert(tool_item_id, chunks);
                    self.shell_output_projection_dirty = true;
                    self.redraw = true;
                }
            }
            UiMsg::Agent(AgentEvent::ApprovalBatch(batch)) => {
                // Route through the owner-aware queue like a child's batch does, so
                // the root's own approvals never overwrite a queued child's batch
                // (or vice versa) without updating `approval_owner` to match.
                match self.latest_session.as_ref().map(Session::id) {
                    Some(root_id) => self.queue_approval(root_id, batch),
                    None => {
                        self.approval_batch = batch;
                        if self.approval_active() {
                            self.todo_view = Default::default();
                        }
                        self.refresh_approval_surface();
                        self.redraw = true;
                    }
                }
            }
            UiMsg::Agent(AgentEvent::ModeChanged(mode_id)) => {
                self.selection_metadata.current_mode = mode_id;
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::SubmissionAccepted { submission_id }) => {
                if self.pending_submission == Some(submission_id) {
                    self.finish_submission(true);
                }
            }
            UiMsg::Agent(AgentEvent::SubmissionFailed {
                submission_id,
                error,
            }) => {
                if self.pending_submission == Some(submission_id) {
                    self.finish_submission(false);
                    self.update(UiMsg::Agent(AgentEvent::Error(error)));
                }
            }
            UiMsg::Agent(AgentEvent::UserTurnsRestored {
                session_id,
                turns,
                failures,
            }) => {
                self.buffered_restorations.push((session_id, turns));
                self.flush_restorations();
                if !failures.is_empty() {
                    self.turn = TurnSummary::Error(
                        failures
                            .iter()
                            .map(|failure| {
                                format!(
                                    "{}: {}",
                                    failure.token,
                                    match failure.reason {
                                        FileReferenceFailureReason::UnknownSkill => "unknown skill",
                                        FileReferenceFailureReason::InvalidSkill =>
                                            "invalid skill package",
                                        FileReferenceFailureReason::SkillInvocationDisabled =>
                                            "skill invocation disabled",
                                        FileReferenceFailureReason::SkillLoadFailed =>
                                            "skill load failed",
                                        FileReferenceFailureReason::InvalidPath => "invalid path",
                                        FileReferenceFailureReason::OutsideWorkspace =>
                                            "outside workspace",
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
                    self.refresh_status();
                }
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::Error(err)) => {
                self.turn = TurnSummary::Error(err.to_string());
                self.refresh_activity();
                self.refresh_status();
                self.redraw = true;
            }
            UiMsg::Agent(AgentEvent::Question(event)) => self.question_event(event),
            UiMsg::Quit => self.quit = true,
        }
    }

    fn restore_input_focus(&mut self) {
        let target = if self.active_question.is_some() {
            Id::Question
        } else if self.approval_active() {
            Id::Approval
        } else {
            let previous = self.approval_return_focus.take();
            if self.inspector.is_some() {
                Id::AgentInspector
            } else if previous == Some(Id::Stream) {
                Id::Stream
            } else {
                Id::Composer
            }
        };
        let _ = self.app.active(&target);
    }

    fn clear_question(&mut self) {
        if self.active_question.take().is_some() {
            let _ = self.app.umount(&Id::Question);
        }
        self.question_submitted = false;
        self.restore_input_focus();
        self.redraw = true;
    }

    fn question_error(&mut self, error: String) {
        self.question_submitted = false;
        let _ = self.app.attr(
            &Id::Question,
            Attribute::Custom(QUESTION_ERROR_ATTR),
            AttrValue::String(error),
        );
        self.redraw = true;
    }

    fn question_event(&mut self, event: QuestionEvent) {
        match event {
            QuestionEvent::Presented { id, request } => {
                if self.active_question.is_some()
                    || self
                        .latest_session
                        .as_ref()
                        .is_some_and(|session| session.id() != id.session_id)
                    || request.validate().is_err()
                {
                    return;
                }
                self.close_picker();
                if let Err(error) = self.app.mount(
                    Id::Question,
                    Box::new(QuestionPanel::new(id, request, self.theme.clone())),
                    Vec::new(),
                ) {
                    self.turn = TurnSummary::Error(error.to_string());
                    self.refresh_status();
                    return;
                }
                self.active_question = Some(id);
                self.question_submitted = false;
                self.restore_input_focus();
            }
            QuestionEvent::Completed { id } | QuestionEvent::Withdrawn { id } => {
                if self.active_question == Some(id) {
                    self.clear_question();
                }
            }
            QuestionEvent::Failed { id, error } => {
                if self.active_question == Some(id) {
                    self.question_error(error.to_string());
                }
            }
        }
        self.redraw = true;
    }

    fn reply_to_question(&mut self, response: QuestionResponse) {
        if self.active_question != Some(response.id) || self.question_submitted {
            return;
        }
        let declined = matches!(
            response.reply,
            crate::agent::question::QuestionReply::Declined {}
        );
        if self.agent_disconnected && declined {
            self.clear_question();
            return;
        }
        if self.send_agent_command(Command::QuestionResponse(response)) {
            self.question_submitted = true;
        } else {
            self.question_error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.to_string());
            if declined {
                self.turn = TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into());
                self.clear_question();
                self.refresh_status();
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

    fn finish_submission(&mut self, accepted: bool) {
        if self.pending_submission.take().is_some() {
            self.set_composer_locked(false);
            if accepted {
                self.clear_composer();
            }
        }
        self.flush_restorations();
        self.redraw = true;
    }

    fn flush_restorations(&mut self) {
        if self.pending_submission.is_some() {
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
            if self
                .app
                .attr(
                    &Id::Composer,
                    Attribute::Custom(COMPOSER_TEXT_ATTR),
                    AttrValue::String(text.join("\n\n")),
                )
                .is_err()
            {
                for key in newly_inserted {
                    self.inserted_restorations.remove(&key);
                }
                self.buffered_restorations = batches;
                return;
            }
            self.composer_line_count = self.composer_text().split('\n').count();
        }
        for (session_id, turns) in batches {
            self.send_agent_command_or_error(Command::AcknowledgeRestoration {
                session_id,
                turn_ids: turns.iter().map(|turn| turn.turn_id).collect(),
            });
        }
    }

    fn is_materializing(&self) -> bool {
        self.latest_session.as_ref().is_some_and(|session| session.turns.iter().any(|turn| matches!(turn, Turn::User(user) if user.status == UserTurnStatus::Materializing)))
    }

    fn submit_composer(&mut self, text: String) {
        if self.pending_submission.is_some() {
            return;
        }

        if self.approval_active() || self.active_question.is_some() {
            return;
        }
        if !crate::input_limits::input_fits(&text) {
            self.turn = TurnSummary::Error(crate::input_limits::INPUT_LIMIT_ERROR.into());
            self.refresh_status();
            self.redraw = true;
            return;
        }
        if let Some(outcome) = dispatch(&text) {
            let preserve_draft = outcome == SlashOutcome::OpenPicker(PickerKind::Agents)
                && self.composer_text().trim() != text.trim();
            if self.apply_slash_outcome(outcome) && !preserve_draft {
                self.clear_composer();
            }
            self.redraw = true;
            return;
        }

        if text.trim().is_empty() {
            self.redraw = true;
            return;
        }
        let skill_request = match crate::ui::realm::slash::registry::resolve_skill(
            &text,
            &self.selection_metadata.skills,
        ) {
            Ok(request) => request,
            Err(error) => {
                self.turn = TurnSummary::Error(error);
                self.refresh_activity();
                self.refresh_status();
                self.redraw = true;
                return;
            }
        };
        self.last_interrupt = None;
        let submission_id = uuid::Uuid::new_v4();
        if self.command_sink.is_some()
            && !self.send_agent_command_or_error(Command::Enqueue {
                submission_id,
                message: UserMessage {
                    content: text,
                    skill_request,
                },
            })
        {
            return;
        }
        self.close_picker();
        self.pending_submission = Some(submission_id);
        self.set_composer_locked(true);
        self.turn = TurnSummary::Streaming;
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    fn apply_owned_event(&mut self, root: uuid::Uuid, owner: uuid::Uuid, event: AgentEvent) {
        if self.latest_session.as_ref().map(Session::id) != Some(root) {
            return;
        }
        match event {
            AgentEvent::ApprovalBatch(batch) => self.queue_approval(owner, batch),
            AgentEvent::SessionEvent { .. } => {}
            event if owner == root => {
                if matches!(&event, AgentEvent::SessionSnapshot(session) if session.id() != owner) {
                    return;
                }
                self.update(UiMsg::Agent(event));
            }
            AgentEvent::SessionSnapshot(session) if session.id() == owner => {
                if self
                    .child_sessions
                    .get(&owner)
                    .and_then(|s| s.delegation())
                    .is_some_and(|d| d.outcome.is_some())
                    && session.delegation().is_some_and(|d| d.outcome.is_none())
                {
                    return;
                }
                if let Some(progress) = self.child_progress.get_mut(&owner) {
                    progress.retain(|item, _| Self::tool_is_running(&session, *item));
                }
                if session
                    .delegation()
                    .is_some_and(|delegation| delegation.outcome.is_some())
                {
                    self.queue_approval(owner, None);
                }
                if self
                    .child_sessions
                    .get(&owner)
                    .and_then(|s| s.delegation())
                    .is_some_and(|d| d.outcome.is_none())
                    && session.delegation().is_some_and(|d| d.outcome.is_some())
                {
                    self.pending_agent_results.insert(owner);
                }
                if !self.agent_launch_order.contains_key(&owner) {
                    let sequence = self.next_agent_launch_sequence;
                    self.next_agent_launch_sequence += 1;
                    self.agent_launch_order.insert(owner, sequence);
                }
                self.child_errors.remove(&owner);
                self.child_render_cache.borrow_mut().remove(&owner);
                self.child_sessions.insert(owner, session);
                self.refresh_agent_picker();
                self.redraw = true;
            }
            AgentEvent::ToolProgress {
                tool_item_id,
                progress,
            } if self
                .child_sessions
                .get(&owner)
                .is_some_and(|session| Self::tool_is_running(session, tool_item_id)) =>
            {
                self.child_progress
                    .entry(owner)
                    .or_default()
                    .insert(tool_item_id, progress);
                self.child_render_cache.borrow_mut().remove(&owner);
                self.redraw = true;
            }
            AgentEvent::Error(error) => {
                self.child_errors.insert(owner, error.to_string());
                self.redraw = true;
            }
            _ => {}
        }
    }

    fn tool_is_running(session: &Session, item_id: uuid::Uuid) -> bool {
        session.turns().iter().any(|turn| matches!(turn,
            Turn::Assistant(assistant) if assistant.items.iter().any(|item| matches!(item,
                Item::Tool(tool) if tool.id() == item_id && tool.status == ToolItemStatus::Running
            ))
        ))
    }

    fn queue_approval(&mut self, owner: uuid::Uuid, batch: Option<ApprovalBatch>) {
        let was_active = self.approval_active();
        let previous_owner = self.approval_owner;
        let batch = batch.filter(|batch| !batch.calls.is_empty());
        if let Some(index) = self.approval_queue.iter().position(|(id, _)| *id == owner) {
            if let Some(batch) = batch {
                self.approval_queue[index].1 = batch;
            } else {
                self.approval_queue.remove(index);
            }
        } else if let Some(batch) = batch {
            self.approval_queue.push_back((owner, batch));
        }
        self.approval_owner = self.approval_queue.front().map(|(id, _)| *id);
        self.approval_batch = self.approval_queue.front().map(|(_, batch)| batch.clone());
        if previous_owner != self.approval_owner {
            let _ = self.app.attr(
                &Id::Approval,
                Attribute::Custom(APPROVAL_SURFACE_ATTR),
                AttrValue::String("null".into()),
            );
            self.approval_confirmed = false;
        }
        if !was_active && self.approval_active() {
            self.todo_view = Default::default();
            self.approval_return_focus = self.app.focus().copied();
        }
        let label = self
            .approval_owner
            .map(|id| {
                let name = self
                    .child_sessions
                    .get(&id)
                    .and_then(Session::delegation)
                    .map(|metadata| metadata.label.as_str())
                    .unwrap_or("Session");
                format!("{name} ({id})")
            })
            .unwrap_or_default();
        let _ = self.app.attr(
            &Id::Approval,
            Attribute::Custom("miso.approval.owner"),
            AttrValue::String(label),
        );
        self.refresh_approval_surface();
        self.redraw = true;
    }

    fn approval_command(&self, command: Command) -> Command {
        match self.approval_owner {
            Some(session_id) => Command::SessionCommand {
                session_id,
                command: Box::new(command),
            },
            None => command,
        }
    }

    fn approval_calls(&self) -> &[ApprovalCall] {
        self.approval_batch
            .as_ref()
            .map_or(&[], |batch| batch.calls.as_slice())
    }

    fn approval_active(&self) -> bool {
        !self.approval_calls().is_empty()
    }

    fn refresh_approval_surface(&mut self) {
        let calls = self.approval_calls();
        if calls.is_empty() {
            self.approval_confirmed = false;
            let _ = self.app.attr(
                &Id::Approval,
                Attribute::Custom(APPROVAL_SURFACE_ATTR),
                AttrValue::String("null".to_string()),
            );
            if self.app.focus() == Some(&Id::Approval) {
                self.restore_input_focus();
            }
            return;
        }
        if calls
            .iter()
            .any(|call| call.decision == ApprovalDecision::Awaiting)
        {
            self.approval_confirmed = false;
        }
        if let Ok(data) = serde_json::to_string(
            self.approval_batch
                .as_ref()
                .expect("non-empty approval calls require a batch"),
        ) {
            let _ = self.app.attr(
                &Id::Approval,
                Attribute::Custom(APPROVAL_SURFACE_ATTR),
                AttrValue::String(data),
            );
        }
        self.restore_input_focus();
    }

    fn decide_approval(&mut self, index: usize, approved: bool) {
        let Some(call) = self.approval_calls().get(index).cloned() else {
            return;
        };
        if call.decision != ApprovalDecision::Awaiting {
            return;
        }
        self.send_agent_command_or_error(self.approval_command(Command::ToolApproval {
            tool_item_id: call.tool_item_id,
            approved,
        }));
    }

    fn confirm_approvals(&mut self) {
        let calls = self.approval_calls();
        if self.approval_confirmed
            || calls.is_empty()
            || calls
                .iter()
                .any(|call| call.decision == ApprovalDecision::Awaiting)
        {
            return;
        }
        if self.send_agent_command_or_error(self.approval_command(Command::ExecuteApprovedTools)) {
            self.approval_confirmed = true;
        }
    }

    fn inspect_key(&mut self, key: tuirealm::event::KeyEvent) {
        use tuirealm::event::{Key, KeyModifiers};
        let Some(view) = self.inspector.as_mut() else {
            return;
        };
        match key.code {
            Key::Esc => {
                self.inspector = None;
                let _ = self.app.active(&Id::Composer);
            }
            Key::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let session_id = view.session_id;
                self.send_agent_command_or_error(Command::SessionCommand {
                    session_id,
                    command: Box::new(Command::Cancel),
                });
            }
            Key::Up => view.scroll = view.scroll.saturating_sub(1),
            Key::Down => view.scroll = view.scroll.saturating_add(1),
            Key::PageUp => view.scroll = view.scroll.saturating_sub(10),
            Key::PageDown => view.scroll = view.scroll.saturating_add(10),
            Key::Home => view.scroll = 0,
            Key::End => view.scroll = usize::MAX,
            Key::Left | Key::Right => {
                let items = super::agents::picker_items(
                    self.child_sessions.values(),
                    &self.hidden_agents,
                    &self.agent_launch_order,
                );
                if let Some(index) = items
                    .iter()
                    .position(|i| i.value == view.session_id.to_string())
                {
                    let next = if key.code == Key::Right {
                        (index + 1) % items.len()
                    } else {
                        (index + items.len() - 1) % items.len()
                    };
                    if let Ok(id) = items[next].value.parse() {
                        view.session_id = id;
                        view.scroll = 0;
                    }
                }
            }
            _ => {}
        }
        self.redraw = true;
    }

    fn view_inspector(&mut self) -> io::Result<()> {
        use ratatui::{layout::Rect, widgets::Paragraph};
        let approval_active = self.approval_active();
        let question_active = self.active_question.is_some();
        let Some(view) = self.inspector.as_mut() else {
            return Ok(());
        };
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        let (width, height) = terminal.size()?;
        let progress = self
            .child_progress
            .get(&view.session_id)
            .into_iter()
            .flatten()
            .map(|(id, progress)| (*id, super::agents::progress_chunks(progress)))
            .collect();
        let mut lines = self
            .child_sessions
            .get(&view.session_id)
            .map(|session| {
                render_session_lines_with_live_shell_output(
                    session,
                    &self.theme,
                    width,
                    self.status_tick,
                    &progress,
                )
                .lines
            })
            .unwrap_or_default();
        if let Some(error) = self.child_errors.get(&view.session_id) {
            lines.push(ratatui::text::Line::from(
                crate::ui::realm::text::sanitize_terminal_text(error),
            ));
        }
        let body_height = height.saturating_sub(2);
        view.scroll = view
            .scroll
            .min(lines.len().saturating_sub(usize::from(body_height)));
        let body: Vec<_> = lines
            .into_iter()
            .skip(view.scroll)
            .take(usize::from(body_height))
            .collect();
        let title = self
            .child_sessions
            .get(&view.session_id)
            .and_then(|s| s.delegation())
            .map(|d| {
                super::agents::header(
                    &d.definition,
                    d.color,
                    &d.label,
                    d.outcome.as_ref(),
                    &self.theme,
                    self.status_tick,
                    width,
                )
            })
            .unwrap_or_else(|| ratatui::text::Line::from("Agent"));
        let app = &mut self.app;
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
            if question_active {
                app.view(&Id::Question, frame, area);
            } else if approval_active {
                app.view(&Id::Approval, frame, area);
            }
        })?;
        self.redraw = false;
        Ok(())
    }

    fn refresh_agent_picker(&mut self) {
        if !self
            .picker
            .as_ref()
            .is_some_and(|p| p.kind() == PickerKind::Agents)
        {
            return;
        }
        let items = super::agents::picker_items(
            self.child_sessions.values(),
            &self.hidden_agents,
            &self.agent_launch_order,
        );
        if let Some(picker) = self
            .picker
            .as_mut()
            .filter(|p| p.kind() == PickerKind::Agents)
        {
            picker.replace_items(items);
        }
    }

    fn open_picker(&mut self, kind: PickerKind) {
        if self.pending_submission.is_some() {
            return;
        }
        // An empty Agents picker is never useful, whether reached via the composer's
        // Down arrow or the /agents slash command.
        if kind == PickerKind::Agents && self.child_sessions.is_empty() {
            return;
        }
        tracing::debug!(
            target: "miso::file_reference",
            kind = ?kind,
            generation = self.file_reference_search_generation,
            "[DEBUG-file-ref] open picker requested"
        );
        let items = match kind {
            PickerKind::Commands => {
                crate::ui::realm::slash::catalog::command_catalog(&self.selection_metadata.skills)
            }
            PickerKind::Help => Vec::new(),
            PickerKind::Agents => super::agents::picker_items(
                self.child_sessions.values(),
                &self.hidden_agents,
                &self.agent_launch_order,
            ),
            PickerKind::Files => {
                self.start_file_reference_search();
                let mut items = self.file_picker_items("");
                items.push(Self::file_picker_loading_item());
                items
            }
            PickerKind::Models => model_catalog(
                &self.selection_metadata.provider_profile,
                self.current_model_name(),
            ),
            PickerKind::Modes => mode_catalog(
                &self.selection_metadata.modes,
                &self.selection_metadata.current_mode,
            ),
            PickerKind::Themes => theme_catalog(self.current_theme_name()),
        };

        self.picker = Some(PickerState::new(kind, items));
        tracing::debug!(
            target: "miso::file_reference",
            kind = ?kind,
            visible_count = self
                .picker
                .as_ref()
                .map(|picker| picker.visible_items().len())
                .unwrap_or_default(),
            "[DEBUG-file-ref] picker opened"
        );
        self.set_composer_picker_active(kind);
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
        let picker_kind = self.picker.as_ref().map(PickerState::kind);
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
                .picker
                .as_ref()
                .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            tracing::debug!(
                target: "miso::file_reference",
                generation,
                current_generation = self.file_reference_search_generation,
                picker_kind = ?self.picker.as_ref().map(PickerState::kind),
                "[DEBUG-file-ref] search completion ignored"
            );
            return;
        }

        self.file_references = files;
        let query = self
            .picker
            .as_ref()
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
        self.picker = Some(picker);
    }

    fn close_picker(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            self.active_file_reference_search_generation
                .store(0, Ordering::Release);
        }
        self.picker = None;
        self.set_composer_picker_inactive();
        self.restore_input_focus();
        self.cursor_visible = true;
        self.cursor_tick = 0;
        self.refresh_cursor_style();
        self.redraw = true;
    }

    fn picker_append(&mut self, ch: char) {
        if ch == ' '
            && self
                .picker
                .as_ref()
                .is_some_and(|p| p.kind() == PickerKind::Agents)
        {
            let id = self
                .picker
                .as_ref()
                .and_then(|p| p.selected_item())
                .and_then(|item| item.value.parse::<uuid::Uuid>().ok());
            if let Some(id) = id
                && self
                    .child_sessions
                    .get(&id)
                    .and_then(|s| s.delegation())
                    .is_some_and(|d| d.outcome.is_none())
            {
                if !self.hidden_agents.remove(&id) {
                    self.hidden_agents.insert(id);
                }
                self.refresh_agent_picker();
            }
            self.redraw = true;
            return;
        }
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            let mut query = self
                .picker
                .as_ref()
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

        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.append_query(ch);
        }
        self.redraw = true;
    }

    fn picker_backspace(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.kind() == PickerKind::Files)
        {
            let mut query = self
                .picker
                .as_ref()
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

        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.pop_query();
        }
        self.redraw = true;
    }

    fn file_picker_paste(&mut self, text: String) {
        let Some(picker) = self
            .picker
            .as_ref()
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
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_next();
        }
        self.redraw = true;
    }

    fn picker_move_previous(&mut self) {
        if let Some(picker) = self.picker.as_mut()
            && picker.kind() != PickerKind::Help
        {
            picker.select_previous();
        }
        self.redraw = true;
    }

    fn picker_select(&mut self) {
        if self.pending_submission.is_some() {
            return;
        }
        let kind = self.picker.as_ref().map(PickerState::kind);
        let selected = self
            .picker
            .as_ref()
            .and_then(|picker| picker.selected_item())
            .cloned();

        match (kind, selected) {
            (Some(PickerKind::Agents), item) => {
                self.close_picker();
                if let Some(id) = item.and_then(|i| i.value.parse().ok()) {
                    self.inspector = Some(super::agents::Inspector {
                        session_id: id,
                        scroll: 0,
                    });
                    let _ = self.app.active(&Id::AgentInspector);
                }
            }
            (Some(PickerKind::Commands), Some(item)) => {
                self.close_picker();
                if let Some(outcome) = dispatch(&format!("/{}", item.value)) {
                    self.apply_slash_outcome(outcome);
                } else {
                    let _ = self.app.attr(
                        &Id::Composer,
                        Attribute::Custom(COMPOSER_TEXT_ATTR),
                        AttrValue::String(format!("/{} ", item.value)),
                    );
                    self.composer_changed(1);
                }
            }
            (Some(PickerKind::Commands), None) => {
                let query = self
                    .picker
                    .as_ref()
                    .map(|picker| picker.query().to_string())
                    .unwrap_or_default();
                self.close_picker();
                if !query.is_empty() {
                    self.submit_composer(format!("/{query}"));
                }
            }
            (Some(PickerKind::Models), Some(item)) => {
                let model = item.value;
                if self.send_agent_command_or_error(Command::SetModel(model.clone())) {
                    self.pending_model = Some(model);
                    self.close_picker();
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
            (Some(PickerKind::Help), _) => self.close_picker(),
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
            .unwrap_or(self.composer_line_count());
    }

    fn cycle_mode(&mut self) {
        if self.picker.is_some() || self.selection_metadata.modes.is_empty() {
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

    fn apply_slash_outcome(&mut self, outcome: SlashOutcome) -> bool {
        match outcome {
            SlashOutcome::OpenPicker(kind) => {
                self.open_picker(kind);
                true
            }
            SlashOutcome::NewSession => self.send_agent_command_or_error(Command::NewSession),
            SlashOutcome::Quit => {
                self.quit = true;
                true
            }
        }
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
        let _ = self.app.attr(
            &Id::Question,
            Attribute::Custom(QUESTION_THEME_ATTR),
            AttrValue::String(theme_name.clone()),
        );
        let _ = self.app.attr(
            &Id::Approval,
            Attribute::Custom(APPROVAL_THEME_ATTR),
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
            &Id::Stream,
            Attribute::Style,
            AttrValue::Style(self.theme.primary_bold),
        );
        self.refresh_cursor_style();
    }

    fn apply_theme(&mut self, theme_name: &str) {
        self.theme = crate::ui::theme::resolve(theme_name);
        self.theme_name = canonical_theme_name(theme_name).to_string();
        self.refresh_themed_components();
    }

    fn current_model_name(&self) -> &str {
        if let Some(model) = self.pending_model.as_deref() {
            return model;
        }

        self.latest_session
            .as_ref()
            .map(|session| session.settings.model.as_str())
            .unwrap_or(&self.selection_metadata.current_model)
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
        if matches!(self.turn, TurnSummary::Streaming)
            && self.status_tick.is_multiple_of(2)
            && self.latest_session_needs_tick_reprojection()
        {
            self.replan_latest_session();
        }
        self.refresh_activity();
        self.refresh_status();
        self.redraw = true;
    }

    fn composer_changed(&mut self, line_count: usize) {
        let hint = crate::ui::realm::slash::registry::resolve_skill(
            &self.composer_text(),
            &self.selection_metadata.skills,
        )
        .ok()
        .flatten()
        .and_then(|request| self.selection_metadata.skills.get(&request.name))
        .and_then(|skill| skill.metadata().argument_hint.clone())
        .unwrap_or_default();
        let _ = self.app.attr(
            &Id::Composer,
            Attribute::Custom(crate::ui::realm::components::composer::COMPOSER_ARGUMENT_HINT_ATTR),
            AttrValue::String(hint),
        );
        self.last_interrupt = None;
        self.composer_line_count = line_count.max(1);
        self.replan_latest_session();
        self.redraw = true;
    }

    fn interrupt(&mut self) {
        if self.approval_active()
            && let Some(owner) = self.approval_owner
        {
            let root_id = self.latest_session.as_ref().map(Session::id);
            if Some(owner) == root_id {
                self.send_agent_command_or_error(self.approval_command(Command::Cancel));
                self.redraw = true;
                return;
            }
            // A queued child's approval overlay: deny every still-Awaiting call
            // rather than cancelling the child. Execution stays explicit — the
            // user still presses Enter to send ExecuteApprovedTools. Stopping a
            // child remains available only from its own inspector (Ctrl-C there).
            let awaiting: Vec<usize> = self
                .approval_calls()
                .iter()
                .enumerate()
                .filter(|(_, call)| call.decision == ApprovalDecision::Awaiting)
                .map(|(index, _)| index)
                .collect();
            for index in awaiting {
                self.decide_approval(index, false);
            }
            self.refresh_activity();
            self.refresh_status();
            self.redraw = true;
            return;
        }
        let has_active_work = self.pending_submission.is_some()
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
            self.turn = TurnSummary::Interrupted;
            self.last_interrupt = None;
        } else if !self.composer_text().is_empty() {
            self.clear_composer();
            self.last_interrupt = None;
        } else {
            let now = Instant::now();
            let should_quit = self
                .last_interrupt
                .map(|last| now.duration_since(last) < Duration::from_millis(500))
                .unwrap_or(false);
            if should_quit {
                self.quit = true;
            } else {
                self.last_interrupt = Some(now);
            }
        }
        self.refresh_activity();
        self.refresh_status();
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
        self.view()?;

        while !self.quit {
            self.drain_agent_events();
            self.drain_background_messages();
            let messages = self
                .app
                .tick(Self::poll_strategy())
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
        self.inspector = None;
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
            terminal.set_inspection(self.inspector.is_some())?;
        }
        if self.inspector.is_some() {
            return self.view_inspector();
        }
        // Width, composer and picker changes can alter both wrapping and the
        // available live area even without a new Agent snapshot.
        self.replan_latest_session();
        let question_active = self.active_question.is_some();
        let approval_active = self.approval_active() && !question_active;
        let picker = self.picker.clone();
        let theme = self.theme.clone();
        let Some(terminal) = self.terminal.as_ref() else {
            return Ok(());
        };

        let terminal_size = terminal.size().unwrap_or((24, 24));
        let terminal_height = terminal_size.1;
        let metrics =
            self.todo_layout_metrics(terminal_size.0, terminal_height, self.stream_line_count);
        let todos = self
            .latest_session
            .as_ref()
            .map(Session::todos)
            .unwrap_or_default();
        let todo_lines = self
            .todo_view
            .lines(todos, terminal_size.0, metrics.todo_height, &theme);
        let viewport_height = if approval_active {
            terminal_height
        } else {
            metrics.viewport_height
        };

        let agent_lines = self.agent_viewport_lines(terminal_size.0, metrics.agents_height);
        let app = &mut self.app;
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        terminal.draw_with_height(viewport_height, |frame| {
            if approval_active {
                app.view(&Id::Approval, frame, frame.area());
                return;
            }
            let areas = Self::layout_areas(frame.area(), metrics);

            app.view(&Id::Stream, frame, areas.stream);
            app.view(&Id::Activity, frame, areas.activity);
            frame.render_widget(ratatui::widgets::Paragraph::new(todo_lines), areas.todos);
            frame.render_widget(ratatui::widgets::Paragraph::new(agent_lines), areas.agents);
            app.view(
                if question_active {
                    &Id::Question
                } else {
                    &Id::Composer
                },
                frame,
                areas.composer,
            );
            if let Some(picker) = picker.as_ref() {
                render_picker_inline(frame, areas.status, picker, &theme);
            } else {
                app.view(&Id::Status, frame, areas.status);
            }
        })?;
        self.redraw = false;
        Ok(())
    }

    fn composer_line_count(&self) -> usize {
        if self.active_question.is_some() {
            let height = self
                .terminal
                .as_ref()
                .and_then(|terminal| terminal.size().ok())
                .map_or(24, |(_, height)| height);
            usize::from((height / 2).clamp(3, 16))
        } else {
            self.composer_line_count
        }
    }

    fn todo_layout_metrics(
        &self,
        width: u16,
        height: u16,
        stream_line_count: usize,
    ) -> LayoutMetrics {
        let todos = self
            .latest_session
            .as_ref()
            .map(Session::todos)
            .unwrap_or_default();
        let base = Self::layout_metrics(
            self.composer_line_count(),
            stream_line_count,
            height,
            self.activity_visible(),
            self.picker.as_ref(),
            self.todo_view.desired_height(todos, width),
        );
        let available = height.saturating_sub(
            base.composer_height
                + base.status_height
                + base.stream_composer_gap_height
                + base.activity_height
                + base.todo_height,
        );
        let agents_height =
            u16::try_from(self.agent_viewport_lines(width, available / 2).len()).unwrap_or(0);
        let mut metrics = Self::layout_metrics(
            self.composer_line_count(),
            stream_line_count,
            height.saturating_sub(agents_height),
            self.activity_visible(),
            self.picker.as_ref(),
            self.todo_view.desired_height(todos, width),
        );
        metrics.agents_height = agents_height;
        metrics.viewport_height = metrics
            .viewport_height
            .saturating_add(agents_height)
            .min(height);
        metrics
    }

    fn agent_viewport_lines(&self, width: u16, height: u16) -> Vec<ratatui::text::Line<'static>> {
        use ratatui::text::{Line, Span};
        if height == 0 || width == 0 {
            return Vec::new();
        }
        let mut sessions: Vec<_> = self.child_sessions.values().filter(|session| {
            let pending = session.delegation().is_some_and(|d| {
                d.outcome.is_none() || self.pending_agent_results.contains(&session.id())
            });
            let delivered = self.latest_session.as_ref().is_some_and(|root| {
                root.turns().iter().any(|turn| matches!(turn,
                    Turn::DelegatedResult(result) if result.attribution().child_session_id == session.id()
                ))
            });
            pending && !delivered && !self.hidden_agents.contains(&session.id())
        }).collect();
        sessions.sort_by_key(|session| {
            (
                self.agent_launch_order
                    .get(&session.id())
                    .copied()
                    .unwrap_or(u64::MAX),
                session.id(),
            )
        });
        let count = sessions.len();
        let max_height = usize::from(height);
        let visible = if count > max_height {
            max_height.saturating_sub(1)
        } else {
            count
        };
        let overflow = usize::from(visible < count);
        let tail_budget = max_height.saturating_sub(visible + overflow);
        let mut blocks = Vec::new();
        for session in sessions.into_iter().take(visible) {
            let d = match session.kind() {
                SessionKind::Delegated(metadata) => metadata,
                SessionKind::Root => unreachable!("filtered to delegated sessions above"),
            };
            let progress = self
                .child_progress
                .get(&session.id())
                .into_iter()
                .flatten()
                .map(|(id, progress)| (*id, super::agents::progress_chunks(progress)))
                .collect();
            let content: Vec<Line<'static>> = if let Some(outcome) = &d.outcome {
                super::projection::split_and_wrap_lines(
                    outcome.response(),
                    usize::from(width.saturating_sub(4).max(1)),
                )
                .into_iter()
                .map(Line::from)
                .collect()
            } else {
                let render_width = width.saturating_sub(4).max(1);
                let tick = if session_needs_tick_reprojection(session) {
                    self.status_tick
                } else {
                    0
                };
                let cached = self
                    .child_render_cache
                    .borrow()
                    .get(&session.id())
                    .filter(|cache| cache.width == render_width && cache.thinking_tick == tick)
                    .map(|cache| Arc::clone(&cache.lines));
                let lines = match cached {
                    Some(lines) => lines,
                    None => {
                        let rendered = Arc::new(
                            super::projection::render_session_content(
                                session,
                                &self.theme,
                                render_width,
                                tick,
                                &progress,
                                false,
                            )
                            .lines,
                        );
                        self.child_render_cache.borrow_mut().insert(
                            session.id(),
                            ChildRenderCache {
                                width: render_width,
                                thinking_tick: tick,
                                lines: Arc::clone(&rendered),
                            },
                        );
                        rendered
                    }
                };
                lines.as_ref().clone()
            };
            let tail: Vec<_> = content
                .into_iter()
                .filter(|line| !line.to_string().trim().is_empty())
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            blocks.push((
                super::agents::header(
                    &d.definition,
                    d.color,
                    &d.label,
                    d.outcome.as_ref(),
                    &self.theme,
                    self.status_tick,
                    width,
                ),
                tail,
            ));
        }
        // Distribute the scarce tail rows evenly, with stable ordering for the remainder.
        let mut allocation = vec![0; blocks.len()];
        let mut remaining = tail_budget;
        for level in 0..3 {
            for (index, (_, tail)) in blocks.iter().enumerate() {
                if remaining > 0 && tail.len() > level {
                    allocation[index] += 1;
                    remaining -= 1;
                }
            }
        }
        let mut lines = Vec::new();
        for ((header, tail), allocated) in blocks.into_iter().zip(allocation) {
            lines.push(header);
            let skip = tail.len().saturating_sub(allocated);
            lines.extend(tail.into_iter().skip(skip).map(|mut line| {
                line.spans.insert(0, Span::raw("    "));
                line
            }));
        }
        if overflow > 0 {
            lines.push(Line::from(Span::styled(
                format!("+{} more agents", count - visible),
                self.theme.muted,
            )));
        }
        lines
    }

    fn activity_visible(&self) -> bool {
        !self.agent_disconnected
            && (self.is_materializing() || matches!(self.turn, TurnSummary::Streaming))
    }

    fn composer_height(
        line_count: usize,
        terminal_height: u16,
        activity_visible: bool,
        status_height: u16,
    ) -> u16 {
        let preferred_height = u16::try_from(line_count)
            .unwrap_or(u16::MAX)
            .saturating_add(COMPOSER_BORDER_HEIGHT)
            .max(MIN_COMPOSER_HEIGHT);
        let reserved_height = MIN_STREAM_HEIGHT
            + STREAM_COMPOSER_GAP_HEIGHT
            + if activity_visible { ACTIVITY_HEIGHT } else { 0 }
            + status_height;
        let max_height = terminal_height
            .saturating_sub(reserved_height)
            .max(MIN_COMPOSER_HEIGHT);

        preferred_height.min(max_height)
    }

    fn picker_status_height(terminal_height: u16, picker: Option<&PickerState>) -> u16 {
        let Some(picker) = picker else {
            return STATUS_HEIGHT;
        };

        let desired_height = match picker.kind() {
            PickerKind::Help => 4,
            _ => u16::try_from(picker.visible_items().len().max(1))
                .unwrap_or(u16::MAX)
                .min(MAX_PICKER_STATUS_HEIGHT),
        };
        let max_height = terminal_height
            .saturating_sub(MIN_STREAM_HEIGHT)
            .saturating_sub(MIN_COMPOSER_HEIGHT)
            .max(STATUS_HEIGHT);

        desired_height.min(max_height)
    }

    fn layout_metrics(
        line_count: usize,
        stream_line_count: usize,
        terminal_height: u16,
        activity_visible: bool,
        picker: Option<&PickerState>,
        desired_todo_height: u16,
    ) -> LayoutMetrics {
        let activity_height = if activity_visible { ACTIVITY_HEIGHT } else { 0 };
        let status_height = Self::picker_status_height(terminal_height, picker);
        let composer_height =
            Self::composer_height(line_count, terminal_height, activity_visible, status_height);
        let reserved_height =
            STREAM_COMPOSER_GAP_HEIGHT + activity_height + status_height + composer_height;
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
            composer_height,
            status_height,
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
                Constraint::Length(metrics.composer_height),
                Constraint::Length(metrics.status_height),
            ])
            .split(area);

        LayoutAreas {
            stream: chunks[0],
            activity: chunks[2],
            todos: chunks[3],
            agents: chunks[4],
            composer: chunks[5],
            status: chunks[6],
        }
    }
}

#[cfg(test)]
mod tests;
