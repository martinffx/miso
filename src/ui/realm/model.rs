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
    Item, ReasoningItemStatus, RestoredUserTurn, Session, ToolItemStatus, Turn, UserMessage,
    UserTurnStatus,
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
        crate::agent::types::Turn::User(_) | crate::agent::types::Turn::Summary(_) => false,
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
            if let Turn::Assistant(assistant) = turn
                && let Some(result) = assistant.attribution()
            {
                self.pending_agent_results.remove(&result.child_session_id);
                // The durable result can beat the final scoped snapshot. Retain its
                // terminal state even if a later root compaction removes the turn.
                if let Some(child) = self.child_sessions.get_mut(&result.child_session_id)
                    && let Some(delegation) = child.delegation.as_mut()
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
                    Turn::Assistant(a) if a.attribution().is_some_and(|result| result.child_session_id == session.id())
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
            let d = session.delegation().unwrap();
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
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use crate::agent::types::{
        AssistantTurn, CallSettings, Item, ReasoningItem, ReasoningItemStatus, ResponseItem,
        Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserItem, UserMessage, UserTurn,
        UserTurnStatus,
    };
    use crate::ui::realm::projection::render_session_lines_with_style;
    use crate::ui::realm::types::{Id, UiMsg};
    use chrono::{DateTime, Utc};
    use ratatui::Frame;
    use ratatui::text::Line;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    struct FakeTerminal {
        inserted: Vec<Vec<Line<'static>>>,
        inspection: bool,
        inspection_transitions: Vec<bool>,
        fail_draw: bool,
        fail_insert: bool,
        restored: bool,
        width: u16,
        last_height: u16,
        screen_height: Option<u16>,
        buffer: Option<ratatui::buffer::Buffer>,
    }

    impl Default for FakeTerminal {
        fn default() -> Self {
            Self {
                inserted: Vec::new(),
                inspection: false,
                inspection_transitions: Vec::new(),
                fail_draw: false,
                fail_insert: false,
                restored: false,
                width: 80,
                last_height: 0,
                screen_height: None,
                buffer: None,
            }
        }
    }

    impl MisoTerminal for FakeTerminal {
        fn draw<F>(&mut self, _render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            if self.fail_draw {
                return Err(io::Error::other("draw failed"));
            }
            Ok(())
        }

        fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.last_height = height;
            if self.screen_height.is_some() && !self.fail_draw {
                let backend = ratatui::backend::TestBackend::new(self.width, height);
                let mut terminal = ratatui::Terminal::new(backend).unwrap();
                terminal.draw(render).unwrap();
                self.buffer = Some(terminal.backend().buffer().clone());
                Ok(())
            } else {
                self.draw(render)
            }
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            Ok((self.width, self.screen_height.unwrap_or(self.last_height)))
        }

        fn set_inspection(&mut self, active: bool) -> io::Result<()> {
            if self.inspection != active {
                self.inspection_transitions.push(active);
            }
            self.inspection = active;
            Ok(())
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            assert!(
                !self.inspection,
                "root history inserted into alternate screen"
            );
            if self.fail_insert {
                return Err(io::Error::other("insert failed"));
            }
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            self.restored = true;
            Ok(())
        }
    }

    fn status_text<T: MisoTerminal>(model: &Model<T>) -> String {
        model
            .app
            .state(&Id::Status)
            .unwrap()
            .unwrap_single()
            .unwrap_string()
    }

    fn activity_text<T: MisoTerminal>(model: &Model<T>) -> String {
        model
            .app
            .state(&Id::Activity)
            .unwrap()
            .unwrap_single()
            .unwrap_string()
    }

    fn write_file(root: &Path, relative: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, "content").unwrap();
    }

    fn test_skills(root: &Path) -> Arc<crate::skills::SkillCatalog> {
        for (name, extra) in [
            ("review", "argument-hint: <path>\n"),
            ("help", ""),
            ("hidden", "user-invocable: false\n"),
            ("broken", "name: wrong\n"),
        ] {
            let package = root.join(".agents/skills").join(name);
            fs::create_dir_all(&package).unwrap();
            fs::write(
                package.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Review code\n{extra}---\nBody"),
            )
            .unwrap();
        }
        Arc::new(crate::skills::SkillCatalog::discover(
            None,
            root,
            None,
            &crate::config::ToolLimits::default(),
        ))
    }

    #[test]
    fn skill_picker_inserts_without_submitting_and_shows_hints_and_diagnostics() {
        let root = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut opts = ModelOpts::test(crate::ui::theme::default_theme());
        opts.command_sink = Some(tx);
        opts.selection_metadata.skills = test_skills(root.path());
        let mut model = Model::<RealmTerminal>::new_test(opts).unwrap();
        model.open_picker(PickerKind::Commands);
        let items = model.picker.as_ref().unwrap().visible_items();
        assert!(items.iter().any(|i| i.value == "skill:help"));
        assert!(
            !items
                .iter()
                .any(|i| i.value == "hidden" || i.value == "broken")
        );
        let review = items
            .iter()
            .find(|i| i.value == "review")
            .expect("skill in picker");
        assert!(review.description.contains("Review code"));
        assert!(review.label.contains("<path>"));
        for ch in "<path>".chars() {
            model.picker.as_mut().unwrap().append_query(ch);
        }
        model.picker_select();
        assert_eq!(model.composer_text(), "/review ");
        assert!(model.picker.is_none());
        assert!(model.pending_submission.is_none());
        assert!(rx.try_recv().is_err());
        let banner = line_texts(&Model::<RealmTerminal>::startup_banner_lines(
            &model.selection_metadata,
        ));
        assert!(
            banner
                .iter()
                .any(|line| line.contains("Skill") && line.contains("broken"))
        );
    }

    #[test]
    fn skill_submission_retains_text_and_rejects_disabled_without_enqueue() {
        let root = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut opts = ModelOpts::test(crate::ui::theme::default_theme());
        opts.command_sink = Some(tx);
        opts.selection_metadata.skills = test_skills(root.path());
        let mut model = Model::<RealmTerminal>::new_test(opts).unwrap();
        model.submit_composer("/hidden".into());
        assert!(rx.try_recv().is_err());
        assert!(model.pending_submission.is_none());
        assert!(status_text(&model).contains("does not allow"));
        model.submit_composer("/skill:help @file arguments".into());
        let Command::Enqueue { message, .. } = rx.try_recv().unwrap() else {
            panic!("enqueue")
        };
        assert_eq!(message.content, "/skill:help @file arguments");
        assert_eq!(
            message.skill_request.unwrap(),
            crate::agent::types::SkillRequest {
                name: "help".into(),
                arguments: "@file arguments".into()
            }
        );
    }

    fn model_with_cwd(cwd: &Path) -> Model<RealmTerminal> {
        Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                current_working_directory: cwd.display().to_string(),
                ..StartupSelectionMetadata::default()
            },
        })
        .unwrap()
    }

    fn send_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code,
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
    }

    fn send_key_with_modifiers<T: MisoTerminal>(
        model: &mut Model<T>,
        code: tuirealm::event::Key,
        modifiers: tuirealm::event::KeyModifiers,
    ) {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent { code, modifiers }),
        );
        model.process_realm_messages(msg.into_iter().collect());
    }

    fn type_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
        for ch in text.chars() {
            send_key(model, tuirealm::event::Key::Char(ch));
        }
    }

    fn paste_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
        let msg = model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste(text.to_string()));
        model.process_realm_messages(msg.into_iter().collect());
    }

    fn finish_file_search<T: MisoTerminal>(model: &mut Model<T>, files: &[&str]) {
        model.update(UiMsg::FileReferenceSearchFinished {
            generation: model.file_reference_search_generation,
            files: files
                .iter()
                .copied()
                .map(FileReference::from_path)
                .collect(),
        });
    }

    fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    fn normalize_rendered_text(text: &str) -> String {
        text.split('\n')
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn first_span_style(line: &Line<'static>) -> ratatui::style::Style {
        line.spans
            .first()
            .map(|span| span.style)
            .unwrap_or_default()
    }

    fn buffer_row_string(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
        let area = buffer.area();
        let width = usize::from(area.width);
        let start = usize::from(row) * width;
        buffer.content()[start..start + width]
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    }

    fn scoped(root: uuid::Uuid, owner: uuid::Uuid, event: AgentEvent) -> UiMsg {
        UiMsg::Agent(AgentEvent::SessionEvent {
            root_session_id: root,
            session_id: owner,
            event: Box::new(event),
        })
    }

    fn send_focused_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
        let id = *model.app.focus().unwrap();
        let msg = model
            .app
            .get_component_mut(&id)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code,
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
        model.process_realm_messages(msg.into_iter().collect());
    }

    #[test]
    fn child_inspector_terminal_siblings_scroll_and_approval_restore_view() {
        use crate::agent::types::{
            AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
        };
        use tuirealm::event::Key;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_test(
            ModelOpts::test(UiTheme::default())
                .with_terminal(FakeTerminal {
                    screen_height: Some(12),
                    ..Default::default()
                })
                .with_command_sink(tx),
        )
        .unwrap();
        let root = Session::new();
        model.apply_session_snapshot(root.clone());
        for (label, outcome) in [
            (
                "Completed child",
                RunOutcome::Completed {
                    response: "done".into(),
                },
            ),
            (
                "Recovered child",
                RunOutcome::Interrupted {
                    incomplete_response: "partial".into(),
                },
            ),
        ] {
            let mut child = Session::new();
            child.delegation = Some(Box::new(DelegationMetadata {
                color: None,
                delegating_session_id: root.id(),
                spawn_tool_call_id: "spawn".into(),
                definition: "general".into(),
                label: label.into(),
                assignment: DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect files".into(),
                },
                outcome: Some(outcome),
            }));
            child.turns.push(assistant_turn(
                &"transcript line\n".repeat(30),
                TurnStatus::Finalized,
            ));
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child),
            ));
        }
        type_text(&mut model, "draft stays");
        model.update(UiMsg::SubmitComposer("/agents".into()));
        assert_eq!(model.composer_text(), "draft stays");
        let first = model
            .picker
            .as_ref()
            .unwrap()
            .selected_item()
            .unwrap()
            .value
            .clone();
        send_focused_key(&mut model, Key::Down);
        let second = model
            .picker
            .as_ref()
            .unwrap()
            .selected_item()
            .unwrap()
            .value
            .clone();
        assert_ne!(first, second);
        send_focused_key(&mut model, Key::Enter);
        let id = model.inspector.as_ref().unwrap().session_id;
        assert_eq!(id.to_string(), second);
        model.view().unwrap();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        let screen = (0..screen.area.height)
            .map(|row| buffer_row_string(screen, row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("Assignment from agent"));
        assert!(screen.contains("Ctrl-C stop viewed agent"));
        assert!(!screen.contains("draft stays"));
        send_focused_key(&mut model, Key::PageDown);
        assert_eq!(model.inspector.as_ref().unwrap().scroll, 10);
        send_focused_key(&mut model, Key::End);
        model.view().unwrap();
        assert!(model.inspector.as_ref().unwrap().scroll > 10);
        send_focused_key(&mut model, Key::Home);
        send_focused_key(&mut model, Key::Left);
        assert_eq!(
            model.inspector.as_ref().unwrap().session_id.to_string(),
            first
        );
        send_focused_key(&mut model, Key::Right);
        assert_eq!(model.inspector.as_ref().unwrap().session_id, id);
        let batch = ApprovalBatch {
            calls: vec![ApprovalCall {
                tool_item_id: uuid::Uuid::new_v4(),
                name: "shell".into(),
                request: crate::tool::ToolApproval {
                    title: "Approval test".into(),
                    details: serde_json::json!({}),
                },
                decision: ApprovalDecision::Awaiting,
            }],
        };
        model.update(scoped(
            root.id(),
            root.id(),
            AgentEvent::ApprovalBatch(Some(batch)),
        ));
        assert_eq!(model.app.focus(), Some(&Id::Approval));
        model.terminal.as_mut().unwrap().width = 40;
        model.terminal.as_mut().unwrap().screen_height = Some(8);
        model.view().unwrap();
        assert_eq!(model.inspector.as_ref().unwrap().session_id, id);
        model.update(scoped(
            root.id(),
            root.id(),
            AgentEvent::ApprovalBatch(None),
        ));
        assert_eq!(model.app.focus(), Some(&Id::AgentInspector));
        model.view().unwrap();
        send_focused_key(&mut model, Key::Char('x'));
        assert_eq!(model.composer_text(), "draft stays");
        send_focused_key(&mut model, Key::Esc);
        model.view().unwrap();
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert_eq!(model.latest_session.as_ref().unwrap().id(), root.id());
        assert!(rx.try_recv().is_err());
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    }

    #[test]
    fn child_inspector_root_transition_restores_composer_without_history_leak() {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        model.apply_session_snapshot(Session::new());
        model.inspector = Some(crate::ui::realm::agents::Inspector {
            session_id: uuid::Uuid::new_v4(),
            scroll: 0,
        });
        model.app.active(&Id::AgentInspector).unwrap();
        model.view().unwrap();
        model.apply_session_snapshot(Session::new());
        model.view().unwrap();
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(model.inspector.is_none());
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    }

    #[test]
    fn child_inspector_renders_owned_live_tool_progress() {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        let root = Session::new();
        model.apply_session_snapshot(root.clone());
        let mut child = viewport_child(&root, "Reviewer");
        let item = uuid::Uuid::new_v4();
        child.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: item,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".into(),
                status: ToolItemStatus::Running,
                input: "{}".into(),
                output: None,
            })],
        ));
        let child_id = child.id();
        model.update(scoped(
            root.id(),
            child_id,
            AgentEvent::SessionSnapshot(child),
        ));
        model.inspector = Some(crate::ui::realm::agents::Inspector {
            session_id: child_id,
            scroll: 0,
        });
        model.update(scoped(
            root.id(),
            child_id,
            AgentEvent::ToolProgress {
                tool_item_id: item,
                progress: crate::tool::context::ToolProgress {
                    text: "child live output".into(),
                    data: None,
                },
            },
        ));
        model.inspector = None;
        model.view().unwrap();
        let live = model
            .agent_viewport_lines(80, 10)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(live.contains("child live output"));
        model.inspector = Some(crate::ui::realm::agents::Inspector {
            session_id: child_id,
            scroll: 0,
        });
        model.view().unwrap();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        let screen = (0..screen.area.height)
            .map(|row| buffer_row_string(screen, row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(screen.contains("child live output"));
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    }

    #[test]
    fn child_inspector_resize_does_not_recommit_existing_root_history() {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        let mut root = Session::new();
        root.turns.push(assistant_turn(
            "Already committed long root response with many words wrapping after a resize",
            TurnStatus::Finalized,
        ));
        model.apply_session_snapshot(root);
        let before = model.terminal.as_ref().unwrap().inserted.clone();
        model.inspector = Some(crate::ui::realm::agents::Inspector {
            session_id: uuid::Uuid::new_v4(),
            scroll: 0,
        });
        model.terminal.as_mut().unwrap().width = 20;
        model.view().unwrap();
        model.inspect_key(tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Esc,
            modifiers: tuirealm::event::KeyModifiers::NONE,
        });
        model.view().unwrap();
        assert_eq!(model.terminal.as_ref().unwrap().inserted, before);
    }

    fn viewport_child(root: &Session, name: &str) -> Session {
        let mut child = Session::new();
        child.delegation = Some(Box::new(crate::agent::types::DelegationMetadata {
            color: Some(crate::agent::types::AgentColor::Purple),
            delegating_session_id: root.id(),
            spawn_tool_call_id: "spawn".into(),
            definition: name.into(),
            label: "Reviewing Authentication".into(),
            assignment: crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            outcome: None,
        }));
        child
    }

    #[test]
    fn agent_render_cache_reused_across_calls_and_invalidated_on_new_snapshot() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let root = Session::default();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        let child = viewport_child(&root, "general");
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child.clone()),
        ));

        let _ = model.agent_viewport_lines(80, 10);
        let first = Arc::as_ptr(
            &model
                .child_render_cache
                .borrow()
                .get(&child.id())
                .expect("first call must populate the cache")
                .lines,
        );

        // A second call with the same width/tick must reuse the cached render
        // rather than walking the session again.
        let _ = model.agent_viewport_lines(80, 10);
        let second = Arc::as_ptr(
            &model
                .child_render_cache
                .borrow()
                .get(&child.id())
                .unwrap()
                .lines,
        );
        assert_eq!(
            first, second,
            "unchanged content must reuse the cached render"
        );

        // A new snapshot for the same child must evict the stale cache entry.
        // (Comparing Arc pointers here would be unreliable: the allocator can
        // legitimately reuse a freed Arc's address for the next allocation.)
        let mut updated = child.clone();
        updated.start_assistant_turn();
        updated.append_response_text("distinctive marker text");
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(updated),
        ));
        assert!(
            model.child_render_cache.borrow().get(&child.id()).is_none(),
            "a new snapshot must evict the stale cache entry"
        );

        // The next render reflects the updated content.
        let lines = model.agent_viewport_lines(80, 10);
        assert!(
            lines
                .iter()
                .any(|line| line.to_string().contains("distinctive marker text")),
            "the render after invalidation must reflect the updated session"
        );
    }

    #[test]
    fn agent_visibility_badges_and_completion_follow_events_without_runtime_commands() {
        use crate::agent::types::RunOutcome;
        use ratatui::style::{Color, Modifier};
        use tuirealm::event::Key;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_test(
            ModelOpts::test(UiTheme::default())
                .with_terminal(FakeTerminal {
                    screen_height: Some(24),
                    ..Default::default()
                })
                .with_command_sink(tx),
        )
        .unwrap();
        let mut root = Session::new();
        // A streaming root prevents the compact result from entering scrollback yet.
        root.turns
            .push(assistant_turn("Root still working", TurnStatus::Streaming));
        model.apply_session_snapshot(root.clone());
        let mut child = viewport_child(&root, "Reviewer");
        child.turns.push(assistant_turn(
            "Old line\nFirst finding\nSecond finding\nFinal finding",
            TurnStatus::Streaming,
        ));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child.clone()),
        ));
        model.view().unwrap();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        let dot = screen
            .content()
            .iter()
            .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
            .unwrap();
        assert_eq!(dot.fg, Color::Magenta);
        assert!(dot.modifier.contains(Modifier::BOLD));
        let badge = screen
            .content()
            .iter()
            .find(|cell| cell.bg == Color::Magenta)
            .unwrap()
            .style();
        model.tick();
        model.tick();
        model.view().unwrap();
        assert!(
            model
                .terminal
                .as_ref()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .content()
                .iter()
                .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
                .unwrap()
                .modifier
                .contains(Modifier::DIM)
        );
        model.open_picker(PickerKind::Agents);
        model.view().unwrap();
        assert!(
            model
                .terminal
                .as_ref()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .content()
                .iter()
                .filter(|cell| cell.bg == Color::Magenta)
                .count()
                >= 2 * " Reviewer ".len()
        );
        for ch in "Reviewer".chars() {
            send_focused_key(&mut model, Key::Char(ch));
        }
        assert_eq!(model.picker.as_ref().unwrap().visible_items().len(), 1);
        send_focused_key(&mut model, Key::Char(' '));
        assert!(model.hidden_agents.contains(&child.id()));
        assert!(
            model
                .picker
                .as_ref()
                .unwrap()
                .selected_item()
                .unwrap()
                .description
                .contains("hidden")
        );
        assert!(model.agent_viewport_lines(80, 10).is_empty());
        send_focused_key(&mut model, Key::Enter);
        model.view().unwrap();
        assert!(
            model
                .terminal
                .as_ref()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .content()
                .iter()
                .any(|cell| cell.bg == badge.bg.unwrap())
        );
        send_focused_key(&mut model, Key::Esc);
        assert!(rx.try_recv().is_err());
        // Hidden children still produce durable compact results.
        child.delegation.as_mut().unwrap().outcome = Some(RunOutcome::Completed {
            response: "Old line\nFirst finding\nSecond finding\nFinal finding".into(),
        });
        root.import_child_result(&child);
        // Root attribution wins even before a terminal child snapshot arrives.
        model.apply_session_snapshot(root.clone());
        model.hidden_agents.clear();
        assert!(model.agent_viewport_lines(80, 10).is_empty());
        model.view().unwrap();
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
        if let Turn::Assistant(turn) = &mut root.turns[0] {
            turn.status = TurnStatus::Finalized;
        }
        model.apply_session_snapshot(root.clone());
        let history = model.terminal.as_ref().unwrap().inserted.clone();
        let lines: Vec<_> = history.iter().flatten().collect();
        let text = lines
            .iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text.matches("Reviewer").count(), 1);
        assert!(text.contains("completed"));
        assert!(!text.contains("Old line"));
        assert!(text.contains("First finding"));
        let header = lines
            .iter()
            .find(|line| line.to_string().contains("Reviewer"))
            .unwrap();
        assert_eq!(header.spans[0].style.fg, Some(Color::Green));
        assert_eq!(header.spans[1].style.bg, badge.bg);
        assert_eq!(header.spans[1].style.fg, badge.fg);
        // Repeated delivery, theme changes and resize cannot recommit a compact block.
        model.apply_session_snapshot(root);
        model.terminal.as_mut().unwrap().width = 20;
        model.apply_theme("catppuccin");
        model.view().unwrap();
        assert_eq!(model.terminal.as_ref().unwrap().inserted, history);
    }

    #[test]
    fn terminal_agent_outcome_remains_readable_with_long_labels_in_view_and_history() {
        use crate::agent::types::RunOutcome;
        use ratatui::{
            buffer::Buffer,
            layout::Rect,
            widgets::{Paragraph, Widget},
        };
        for width in [80, 24, 17, 9] {
            let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
                FakeTerminal {
                    width,
                    screen_height: Some(24),
                    ..Default::default()
                },
            ))
            .unwrap();
            let mut root = Session::new();
            model.apply_session_snapshot(root.clone());
            let mut child = viewport_child(&root, "検証ReviewerWithALongName");
            child.delegation.as_mut().unwrap().color = None;
            child.delegation.as_mut().unwrap().label =
                "検証 Authentication and session expiry handling ".repeat(5);
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            child.delegation.as_mut().unwrap().outcome = Some(RunOutcome::Completed {
                response: "done".into(),
            });
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            let full_badge_background = model.agent_viewport_lines(120, 10)[0].spans[1]
                .style
                .bg
                .unwrap();
            model.view().unwrap();
            let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
            assert!(
                (0..screen.area.height)
                    .any(|row| buffer_row_string(screen, row).contains("completed")),
                "viewport width {width}"
            );
            if width >= 17 {
                assert!(
                    screen
                        .content()
                        .iter()
                        .any(|cell| cell.bg == full_badge_background)
                );
            }
            model.inspector = Some(super::super::agents::Inspector {
                session_id: child.id(),
                scroll: 0,
            });
            model.view().unwrap();
            assert!(
                buffer_row_string(model.terminal.as_ref().unwrap().buffer.as_ref().unwrap(), 0)
                    .contains("completed"),
                "inspector width {width}"
            );
            model.inspector = None;
            root.import_child_result(&child);
            model.apply_session_snapshot(root);
            let lines: Vec<_> = model
                .terminal
                .as_ref()
                .unwrap()
                .inserted
                .iter()
                .flatten()
                .cloned()
                .collect();
            assert!(lines[0].width() <= usize::from(width));
            let mut buffer = Buffer::empty(Rect::new(0, 0, width, lines.len() as u16));
            Paragraph::new(lines).render(buffer.area, &mut buffer);
            assert!(
                buffer_row_string(&buffer, 0).contains("completed"),
                "history width {width}"
            );
        }
    }

    #[test]
    fn terminal_child_waits_for_durable_result_and_recovered_children_stay_out_of_viewport() {
        use crate::agent::types::RunOutcome;
        for (outcome, label, color) in [
            (
                RunOutcome::Completed {
                    response: "done".into(),
                },
                "completed",
                UiTheme::default().badge_ok.fg,
            ),
            (
                RunOutcome::Failed {
                    error: "failed provider".into(),
                    incomplete_response: "partial".into(),
                },
                "failed",
                UiTheme::default().badge_bad.fg,
            ),
            (
                RunOutcome::Cancelled {
                    incomplete_response: "partial".into(),
                },
                "canceled",
                UiTheme::default().muted.fg,
            ),
            (
                RunOutcome::Interrupted {
                    incomplete_response: "partial".into(),
                },
                "interrupted",
                UiTheme::default().muted.fg,
            ),
        ] {
            let mut model = Model::new_test(
                ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
            )
            .unwrap();
            let mut root = Session::new();
            model.apply_session_snapshot(root.clone());
            let mut child = viewport_child(&root, "Reviewer");
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            child.delegation.as_mut().unwrap().outcome = Some(outcome);
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            let pending = model.agent_viewport_lines(80, 10);
            assert!(pending[0].to_string().contains(label));
            assert_eq!(pending[0].spans[0].style.fg, color);
            assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
            root.import_child_result(&child);
            model.apply_session_snapshot(root.clone());
            assert!(model.agent_viewport_lines(80, 10).is_empty());
            assert!(!model.pending_agent_results.contains(&child.id()));
            let mut stale = child.clone();
            stale.delegation.as_mut().unwrap().outcome = None;
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(stale),
            ));
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            let mut compacted = root.clone();
            compacted.turns.clear();
            model.apply_session_snapshot(compacted);
            assert!(model.agent_viewport_lines(80, 10).is_empty());
            assert!(!model.pending_agent_results.contains(&child.id()));
            // A fresh UI receives persisted terminal snapshots, without showing them as live.
            let mut recovered = Model::new_test(
                ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
            )
            .unwrap();
            recovered.apply_session_snapshot(root.clone());
            recovered.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child),
            ));
            assert!(recovered.agent_viewport_lines(80, 10).is_empty());
        }
    }

    #[test]
    fn viewport_shrinks_tails_before_headers_and_protects_controls_on_small_screens() {
        let mut model = Model::new_test(
            ModelOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        let root = Session::new();
        model.apply_session_snapshot(root.clone());
        for name in ["First", "Second", "Third"] {
            let mut child = viewport_child(&root, name);
            child
                .turns
                .push(assistant_turn("one\ntwo\nthree", TurnStatus::Streaming));
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child),
            ));
        }
        let full = model.agent_viewport_lines(80, 12);
        assert_eq!(full.len(), 12);
        let short = model.agent_viewport_lines(80, 6);
        assert_eq!(short.len(), 6);
        assert_eq!(
            short
                .iter()
                .filter(|line| line.to_string().contains("⏺"))
                .count(),
            3
        );
        assert_eq!(
            short
                .iter()
                .filter(|line| line.to_string().trim() == "three")
                .count(),
            3
        );
        let tiny = model.agent_viewport_lines(80, 2);
        assert_eq!(tiny.len(), 2);
        assert_eq!(tiny[0], full[0]);
        assert!(tiny[1].to_string().contains("+2 more agents"));
        for height in 1..=24 {
            model.terminal.as_mut().unwrap().screen_height = Some(height);
            let metrics = model.todo_layout_metrics(80, height, 0);
            assert!(
                metrics.agents_height
                    <= height.saturating_sub(metrics.composer_height + metrics.status_height) / 2
            );
            model.view().unwrap();
            assert!(model.terminal.as_ref().unwrap().last_height <= height);
        }
    }

    #[test]
    fn running_agent_is_visible_and_pulses_while_root_idle() {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        let root = Session::new();
        model.apply_session_snapshot(root.clone());
        let mut child = Session::new();
        child.delegation = Some(Box::new(crate::agent::types::DelegationMetadata {
            color: None,
            delegating_session_id: root.id(),
            spawn_tool_call_id: "spawn".into(),
            definition: "Reviewer".into(),
            label: "Reviewing Authentication".into(),
            assignment: crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            outcome: None,
        }));
        child.turns.push(assistant_turn(
            "Old line\nRead auth.rs\nRead session.rs\nChecking expiry",
            TurnStatus::Streaming,
        ));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child.clone()),
        ));
        model.view().unwrap();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        let text: String = screen.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("Reviewer"));
        assert!(text.contains("Checking expiry"));
        assert!(!text.contains("Old line"));
        assert!(!text.contains("Assignment banner"));
        let before = model.status_tick;
        model.tick();
        model.tick();
        assert_eq!(model.status_tick, before + 2);
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
        let automatic = model.agent_viewport_lines(80, 10)[0].spans[1].style.bg;
        model.apply_theme("catppuccin");
        let themed = model.agent_viewport_lines(80, 10)[0].spans[1].style.bg;
        assert_ne!(automatic, themed);
        // A fresh model renders the same definition with the same theme color.
        let mut restarted = Model::new_test(
            ModelOpts::test(crate::ui::theme::resolve("catppuccin"))
                .with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        restarted.apply_session_snapshot(root.clone());
        restarted.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child),
        ));
        assert_eq!(
            restarted.agent_viewport_lines(80, 10)[0].spans[1].style.bg,
            themed
        );
    }

    #[test]
    fn child_inspector_navigation_preserves_root_and_commits_once() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::new_test(
            ModelOpts::test(UiTheme::default())
                .with_terminal(FakeTerminal {
                    screen_height: Some(24),
                    ..Default::default()
                })
                .with_command_sink(tx),
        )
        .unwrap();
        let mut root = Session::new();
        model.apply_session_snapshot(root.clone());
        let mut child = Session::new();
        child.delegation = Some(Box::new(crate::agent::types::DelegationMetadata {
            color: None,
            delegating_session_id: root.id(),
            spawn_tool_call_id: "spawn".into(),
            definition: "general".into(),
            label: "Inspect".into(),
            assignment: crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Child assignment".into(),
            },
            outcome: None,
        }));
        child
            .turns
            .push(assistant_turn("Child only", TurnStatus::Finalized));
        model.child_sessions.insert(child.id(), child.clone());
        send_focused_key(&mut model, tuirealm::event::Key::Down);
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Agents)
        );
        send_focused_key(&mut model, tuirealm::event::Key::Enter);
        assert_eq!(
            model.inspector.as_ref().map(|v| v.session_id),
            Some(child.id())
        );
        assert_eq!(model.latest_session.as_ref().unwrap().id(), root.id());
        assert!(rx.try_recv().is_err());
        model.view().unwrap();
        root.turns
            .push(assistant_turn("Root accumulated", TurnStatus::Finalized));
        model.apply_session_snapshot(root);
        model.view().unwrap();
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
        model.inspect_key(tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('c'),
            modifiers: tuirealm::event::KeyModifiers::CONTROL,
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: child.id(),
                command: Box::new(Command::Cancel)
            }
        );
        send_focused_key(&mut model, tuirealm::event::Key::Esc);
        model.view().unwrap();
        model.view().unwrap();
        let history = model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(history.matches("Root accumulated").count(), 1);
        assert!(!history.contains("Child"));
        assert!(model.inspector.is_none());
        assert_eq!(
            model.terminal.as_ref().unwrap().inspection_transitions,
            [true, false]
        );
    }

    #[test]
    fn attributed_child_snapshot_never_replaces_root() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let root = Session::default();
        let child = Session::default();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child.clone()),
        ));
        assert_eq!(model.latest_session.as_ref().unwrap().id(), root.id());
        assert_eq!(model.child_sessions.get(&child.id()), Some(&child));
    }

    #[test]
    fn attributed_progress_and_errors_are_isolated_and_stale_events_ignored() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let root = Session::default();
        let mut child = Session::default();
        let item = uuid::Uuid::new_v4();
        child.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: item,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".into(),
                status: ToolItemStatus::Running,
                input: "{}".into(),
                output: None,
            })],
        ));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child.clone()),
        ));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::Error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            )),
        ));
        assert_eq!(
            model.child_errors.get(&child.id()).map(String::as_str),
            Some("child failed")
        );
        assert_eq!(model.turn, TurnSummary::Idle);
        let progress = crate::tool::context::ToolProgress {
            text: "child only".into(),
            data: None,
        };
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::ToolProgress {
                tool_item_id: item,
                progress,
            },
        ));
        assert!(model.shell_output.is_empty());
        assert_eq!(model.child_progress[&child.id()][&item].text, "child only");
        model.update(scoped(
            uuid::Uuid::new_v4(),
            root.id(),
            AgentEvent::Error(crate::agent::protocol::AgentError::Other("stale".into())),
        ));
        assert_eq!(model.turn, TurnSummary::Idle);
        let new_root = Session::default();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(new_root)));
        model.update(scoped(
            root.id(),
            child.id(),
            AgentEvent::SessionSnapshot(child),
        ));
        assert!(model.child_sessions.is_empty());
    }

    #[test]
    fn child_errors_clear_on_next_advancing_snapshot_for_that_child() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let root = Session::default();
        let child = Session::default();
        let child_id = child.id();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        model.update(scoped(
            root.id(),
            child_id,
            AgentEvent::SessionSnapshot(child.clone()),
        ));
        model.update(scoped(
            root.id(),
            child_id,
            AgentEvent::Error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            )),
        ));
        assert_eq!(
            model.child_errors.get(&child_id).map(String::as_str),
            Some("child failed")
        );
        // The next advancing snapshot for the SAME child, under the SAME root,
        // clears the stale error rather than leaving it around indefinitely.
        model.update(scoped(
            root.id(),
            child_id,
            AgentEvent::SessionSnapshot(child),
        ));
        assert!(!model.child_errors.contains_key(&child_id));
    }

    #[test]
    fn agents_sort_by_launch_order_not_uuid() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let root = Session::default();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        let mut children = Vec::new();
        for _ in 0..4 {
            let child = viewport_child(&root, "general");
            model.update(scoped(
                root.id(),
                child.id(),
                AgentEvent::SessionSnapshot(child.clone()),
            ));
            children.push(child);
        }
        // Sanity: UUIDs are not already in launch order, so a naive UUID sort
        // would not coincidentally match — otherwise this test proves nothing.
        let mut by_uuid = children.clone();
        by_uuid.sort_by_key(|s| s.id());
        assert_ne!(
            by_uuid.iter().map(Session::id).collect::<Vec<_>>(),
            children.iter().map(Session::id).collect::<Vec<_>>(),
            "test fixture must not already be UUID-sorted"
        );

        let items = crate::ui::realm::agents::picker_items(
            model.child_sessions.values(),
            &model.hidden_agents,
            &model.agent_launch_order,
        );
        let ids: Vec<_> = items.iter().map(|item| item.value.clone()).collect();
        let expected: Vec<_> = children.iter().map(|s| s.id().to_string()).collect();
        assert_eq!(ids, expected);
    }

    #[test]
    fn empty_agents_picker_does_not_open() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::Agent(
            AgentEvent::SessionSnapshot(Session::default()),
        ));
        assert!(model.child_sessions.is_empty());
        model.update(UiMsg::OpenPicker(PickerKind::Agents));
        assert!(model.picker.is_none());
    }

    #[test]
    fn attributed_approvals_queue_route_and_restore_focus() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let root = Session::default();
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let item = uuid::Uuid::new_v4();
        let batch = ApprovalBatch {
            calls: vec![ApprovalCall {
                tool_item_id: item,
                name: "shell".into(),
                request: crate::tool::ToolApproval {
                    title: "test".into(),
                    details: serde_json::json!({}),
                },
                decision: ApprovalDecision::Awaiting,
            }],
        };
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        model.app.active(&Id::Stream).unwrap();
        for owner in [first, second] {
            model.update(scoped(
                root.id(),
                owner,
                AgentEvent::ApprovalBatch(Some(batch.clone())),
            ));
        }
        let third = uuid::Uuid::new_v4();
        model.update(scoped(
            root.id(),
            third,
            AgentEvent::ApprovalBatch(Some(batch.clone())),
        ));
        model.update(scoped(root.id(), third, AgentEvent::ApprovalBatch(None)));
        assert_eq!(model.approval_queue.len(), 2);
        assert_eq!(model.approval_owner, Some(first));
        model.update(UiMsg::ApprovalDecide(0, true));
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: first,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: item,
                    approved: true
                })
            }
        );
        model.update(UiMsg::ApprovalConfirm);
        assert!(rx.try_recv().is_err());
        let mut decided = batch.clone();
        decided.calls[0].decision = ApprovalDecision::Approved;
        model.update(scoped(
            root.id(),
            first,
            AgentEvent::ApprovalBatch(Some(decided)),
        ));
        model.update(UiMsg::ApprovalConfirm);
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: first,
                command: Box::new(Command::ExecuteApprovedTools)
            }
        );
        model.update(scoped(root.id(), first, AgentEvent::ApprovalBatch(None)));
        // Esc/Ctrl-C on a queued child's approval denies its Awaiting calls rather
        // than cancelling the child outright; execution still requires the
        // explicit ApprovalConfirm step.
        model.update(UiMsg::Interrupt);
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: second,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: item,
                    approved: false,
                })
            }
        );
        model.update(scoped(
            uuid::Uuid::new_v4(),
            second,
            AgentEvent::ApprovalBatch(None),
        ));
        assert!(model.approval_active());
        model.update(scoped(root.id(), second, AgentEvent::ApprovalBatch(None)));
        assert_eq!(model.app.focus(), Some(&Id::Stream));
    }

    #[test]
    fn interrupt_on_child_approval_while_viewing_root_denies_all_without_cancelling() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let root = Session::default();
        let child = uuid::Uuid::new_v4();
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        // No inspector is opened: the root view stays active throughout.
        assert!(model.inspector.is_none());
        model.update(scoped(
            root.id(),
            child,
            AgentEvent::ApprovalBatch(Some(ApprovalBatch {
                calls: vec![
                    ApprovalCall {
                        tool_item_id: first,
                        name: "shell".into(),
                        request: crate::tool::ToolApproval {
                            title: "first".into(),
                            details: serde_json::json!({}),
                        },
                        decision: ApprovalDecision::Awaiting,
                    },
                    ApprovalCall {
                        tool_item_id: second,
                        name: "shell".into(),
                        request: crate::tool::ToolApproval {
                            title: "second".into(),
                            details: serde_json::json!({}),
                        },
                        decision: ApprovalDecision::Awaiting,
                    },
                ],
            })),
        ));
        assert_eq!(model.approval_owner, Some(child));

        // Ctrl-C and Esc both dispatch UiMsg::Interrupt (approval.rs).
        model.update(UiMsg::Interrupt);

        let mut denied = [false; 2];
        for _ in 0..2 {
            match rx.try_recv().unwrap() {
                Command::SessionCommand {
                    session_id,
                    command,
                } => {
                    assert_eq!(
                        session_id, child,
                        "denial must target the child, not cancel it"
                    );
                    match *command {
                        Command::ToolApproval {
                            tool_item_id,
                            approved,
                        } => {
                            assert!(!approved);
                            if tool_item_id == first {
                                denied[0] = true;
                            } else if tool_item_id == second {
                                denied[1] = true;
                            } else {
                                panic!("unexpected tool_item_id");
                            }
                        }
                        other => panic!("expected a denial, got {other:?}"),
                    }
                }
                other => panic!("expected a scoped denial, got {other:?}"),
            }
        }
        assert_eq!(denied, [true, true]);
        assert!(rx.try_recv().is_err(), "no Cancel or extra command sent");
        // The child was never stopped: its batch (still Awaiting locally, pending
        // the agent's echo) remains active, not cleared as it would be on Cancel.
        assert!(model.approval_active());
        assert_eq!(model.approval_owner, Some(child));
    }

    #[test]
    fn root_approval_batch_queues_behind_a_displayed_child_batch_without_misrouting() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let root = Session::default();
        let child = uuid::Uuid::new_v4();
        let child_item = uuid::Uuid::new_v4();
        let root_item = uuid::Uuid::new_v4();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(root.clone())));
        model.update(scoped(
            root.id(),
            child,
            AgentEvent::ApprovalBatch(Some(ApprovalBatch {
                calls: vec![ApprovalCall {
                    tool_item_id: child_item,
                    name: "shell".into(),
                    request: crate::tool::ToolApproval {
                        title: "child call".into(),
                        details: serde_json::json!({}),
                    },
                    decision: ApprovalDecision::Awaiting,
                }],
            })),
        ));
        assert_eq!(model.approval_owner, Some(child));

        // The root's own batch arrives, unscoped, while the child's is displayed.
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(
            ApprovalBatch {
                calls: vec![ApprovalCall {
                    tool_item_id: root_item,
                    name: "shell".into(),
                    request: crate::tool::ToolApproval {
                        title: "root call".into(),
                        details: serde_json::json!({}),
                    },
                    decision: ApprovalDecision::Awaiting,
                }],
            },
        ))));

        // The child's batch must still be the one displayed and targeted: the
        // root's arrival must not silently retarget decisions to the child, nor
        // overwrite the display while still routing to the child's session.
        assert_eq!(model.approval_owner, Some(child));
        assert_eq!(model.approval_calls()[0].tool_item_id, child_item);
        assert_eq!(model.approval_queue.len(), 2);

        model.update(UiMsg::ApprovalDecide(0, true));
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: child,
                command: Box::new(Command::ToolApproval {
                    tool_item_id: child_item,
                    approved: true,
                })
            }
        );

        // Once the child's batch clears, the root's queued batch becomes current.
        model.update(scoped(root.id(), child, AgentEvent::ApprovalBatch(None)));
        assert_eq!(model.approval_owner, Some(root.id()));
        assert_eq!(model.approval_calls()[0].tool_item_id, root_item);
    }

    #[test]
    fn validation_app_mounts_initial_components() {
        let app = Model::<RealmTerminal>::validation_app().unwrap();

        assert!(app.mounted(&Id::Activity));
        assert!(app.mounted(&Id::Composer));
        assert!(app.mounted(&Id::Stream));
        assert!(app.mounted(&Id::Status));
        assert!(app.mounted(&Id::GlobalEvents));
        assert_eq!(app.focus(), Some(&Id::Composer));
    }

    #[test]
    fn runtime_polling_processes_one_event_at_a_time() {
        assert!(matches!(
            Model::<RealmTerminal>::poll_strategy(),
            PollStrategy::Once(_)
        ));
    }

    #[test]
    fn run_restores_terminal_when_initial_view_fails() {
        let terminal = FakeTerminal {
            fail_draw: true,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        let result = model.run();

        assert!(result.is_err());
        assert!(model.terminal.as_ref().unwrap().restored);
    }

    #[test]
    fn startup_banner_is_inserted_once_before_first_view() {
        let terminal = FakeTerminal {
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.insert_startup_banner_once();
        model.insert_startup_banner_once();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        let inserted = line_texts(&terminal.inserted[0]);
        assert_eq!(inserted[0], "");
        assert!(inserted[1].contains("version: 0.1.0"));
        assert!(inserted[2].contains("provider: openai_oauth"));
        assert!(inserted[4].contains("cwd: ."));
        assert!(inserted[5].contains("theme: default"));
        assert_eq!(inserted.last().cloned(), Some(String::new()));
    }

    #[test]
    fn current_theme_name_tracks_configured_theme() {
        let model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::dracula_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                current_theme: "dracula".to_string(),
                ..StartupSelectionMetadata::default()
            },
        })
        .unwrap();

        assert_eq!(model.current_theme_name(), "dracula");
    }

    #[test]
    fn apply_theme_updates_current_theme_name() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_theme("solarized");

        assert_eq!(model.current_theme_name(), "solarized");
    }

    #[test]
    fn update_handles_tick_redraw_and_quit() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Tick);
        assert!(model.redraw);

        model.redraw = false;
        model.update(crate::ui::realm::types::UiMsg::Redraw);
        assert!(model.redraw);

        model.update(crate::ui::realm::types::UiMsg::Quit);
        assert!(model.quit);
    }

    #[test]
    fn status_changes_on_submit_snapshot_interrupt_and_error() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");

        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("done", TurnStatus::Finalized));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert_eq!(status_text(&model), "");

        model.turn = TurnSummary::Streaming;
        model.update(UiMsg::Interrupt);
        assert_eq!(activity_text(&model), "");
        assert_eq!(status_text(&model), "interrupted");

        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("boom".to_string()),
        )));
        assert_eq!(status_text(&model), "error: boom");
    }

    #[test]
    fn activity_text_spins_while_streaming() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::SubmitComposer("hello".to_string()));
        let first = activity_text(&model);

        model.update(UiMsg::Tick);
        let second = activity_text(&model);

        assert_eq!(first, "⠋ working...");
        assert_eq!(second, "⠙ working...");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn model_dispatches_existing_agent_command_protocol() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.send_agent_command(Command::Enqueue {
            submission_id: uuid::Uuid::nil(),
            message: UserMessage::new("hello"),
        });
        model.send_agent_command(Command::Cancel);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::Enqueue {
                submission_id: uuid::Uuid::nil(),
                message: UserMessage::new("hello"),
            }
        );
        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    }

    #[test]
    fn drain_agent_events_updates_model_from_session_snapshot() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("", TurnStatus::Streaming));
        tx.try_send(AgentEvent::SessionSnapshot(session.clone()))
            .unwrap();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_agent_events(AgentEventSource::new(rx)),
        )
        .unwrap();
        model.redraw = false;

        let drained = model.drain_agent_events();

        assert_eq!(drained, 1);
        assert_eq!(model.projection.live_text.as_str(), "");
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");
        assert!(model.redraw);
    }

    #[test]
    fn disconnect_after_submission_failure_keeps_draft_available() {
        let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(4);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_command_sink(command_tx)
                .with_agent_events(AgentEventSource::new(event_rx)),
        )
        .unwrap();
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("keep me".into()));
        model.update(UiMsg::SubmitComposer("keep me".into()));
        let Command::Enqueue { submission_id, .. } = command_rx.try_recv().unwrap() else {
            panic!("enqueue");
        };
        event_tx
            .try_send(AgentEvent::SubmissionFailed {
                submission_id,
                error: crate::agent::protocol::AgentError::Other("disk full".into()),
            })
            .unwrap();
        drop(event_tx);
        drop(command_rx);
        model.drain_agent_events();
        assert!(!model.quit);
        assert_eq!(model.composer_text(), "keep me");
        assert_eq!(status_text(&model), "error: disk full");
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("!".into()));
        assert_eq!(model.composer_text(), "keep me!");
        model.update(UiMsg::Interrupt);
        assert_eq!(model.composer_text(), "");
    }

    #[test]
    fn drain_agent_events_quits_when_agent_channel_disconnects() {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        drop(tx);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_agent_events(AgentEventSource::new(rx)),
        )
        .unwrap();

        let drained = model.drain_agent_events();

        assert_eq!(drained, 0);
        assert!(model.quit);
    }

    fn user_turn(text: &str) -> Turn {
        Turn::User(UserTurn {
            id: uuid::Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: timestamp(),
            items: vec![UserItem {
                skill_request: None,
                text: text.to_string(),
            }],
            tool_items: Vec::new(),
            status: UserTurnStatus::Done,
        })
    }

    fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
        Turn::Assistant(AssistantTurn {
            attribution: None,
            id: uuid::Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: matches!(status, TurnStatus::Finalized | TurnStatus::Interrupted)
                .then_some(timestamp()),
            items: vec![Item::Response(ResponseItem {
                id: uuid::Uuid::new_v4(),
                text: text.to_string(),
            })],
            status,
        })
    }

    fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
        Turn::Assistant(AssistantTurn {
            attribution: None,
            id: uuid::Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
            items,
            status,
        })
    }

    fn assistant_turn_with_thinking(thinking: &str, response: &str, status: TurnStatus) -> Turn {
        assistant_turn_with_items(
            status,
            vec![
                Item::Reasoning(ReasoningItem::new(thinking, ReasoningItemStatus::Running)),
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: response.to_string(),
                }),
            ],
        )
    }

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn todo_session(count: usize) -> Session {
        use crate::agent::todo::{TodoItem, TodoStatus};
        Session {
            todos: (0..count)
                .map(|index| TodoItem {
                    content: format!("Task {index:02}: {}", "description ".repeat(10)),
                    status: if index == 0 {
                        TodoStatus::InProgress
                    } else {
                        TodoStatus::Todo
                    },
                })
                .collect(),
            ..Session::default()
        }
    }

    fn todo_model() -> Model<FakeTerminal> {
        Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
                width: 40,
                screen_height: Some(16),
                ..Default::default()
            }),
        )
        .unwrap()
    }

    #[test]
    fn todo_identical_replacement_resets_scroll_once() {
        let mut model = todo_model();
        let mut session = todo_session(20);
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.todo_view.full = true;
        model.todo_view.scroll = 5;
        session.start_assistant_turn();
        let snapshot = serde_json::json!({"todos": session.todos()});
        let id = session
            .append_provider_tool_call("p", "c", "todo", snapshot.to_string())
            .unwrap();
        session
            .prepare_provider_tool(
                id,
                crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
            )
            .unwrap();
        session.start_provider_tool_item(id).unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        assert_eq!(model.todo_view.scroll, 5);
        session
            .settle_provider_tool(
                id,
                crate::tool::ToolResult::from_execution(
                    Ok(crate::tool::ToolOutput {
                        text: "Checklist updated.".into(),
                        data: Some(Box::new(snapshot)),
                        ..Default::default()
                    }),
                    true,
                ),
            )
            .unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        assert_eq!(model.todo_view.scroll, 0);
        assert!(model.todo_view.full);
        model.todo_view.scroll = 5;
        session.append_response_text("continuation");
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert_eq!(model.todo_view.scroll, 5);
    }

    #[test]
    fn todo_keys_keep_composer_focus_draft_and_cursor() {
        use tuirealm::event::{Key, KeyModifiers};
        let mut model = todo_model();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(todo_session(20))));
        type_text(&mut model, "abc");
        send_key(&mut model, Key::Left);
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        assert!(model.todo_view.full);
        model.view().unwrap();
        send_key(&mut model, Key::PageDown);
        assert!(model.todo_view.scroll > 0);
        assert_eq!(model.composer_text(), "abc");
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        send_key(&mut model, Key::PageUp);
        assert_eq!(model.todo_view.scroll, 0);
        type_text(&mut model, "X");
        paste_text(&mut model, "Y");
        assert_eq!(model.composer_text(), "abXYc");
        send_key(&mut model, Key::Esc);
        assert!(model.todo_view.full, "Esc retains Composer behavior");
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        assert!(!model.todo_view.full);
        assert_eq!(model.composer_text(), "");
    }

    #[test]
    fn todo_view_resets_only_for_session_clear_approval_or_replacement() {
        use tuirealm::event::{Key, KeyModifiers};
        let mut model = todo_model();
        let mut session = todo_session(20);
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        model.view().unwrap();
        send_key(&mut model, Key::PageDown);
        let scroll = model.todo_view.scroll;
        assert!(scroll > 0);
        session.start_assistant_turn();
        session.append_response_text("streaming");
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        assert_eq!(model.todo_view.scroll, scroll);
        session.todos[1].content = "replacement".into();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        assert!(model.todo_view.full);
        assert_eq!(model.todo_view.scroll, 0);
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(
            ApprovalBatch {
                calls: vec![ApprovalCall {
                    tool_item_id: uuid::Uuid::new_v4(),
                    name: "shell".into(),
                    request: crate::tool::ToolApproval {
                        title: "Run command".into(),
                        details: serde_json::json!({"command":"pwd"}),
                    },
                    decision: ApprovalDecision::Awaiting,
                }],
            },
        ))));
        assert!(!model.todo_view.full);
        assert_eq!(model.app.focus(), Some(&Id::Approval));
        model.update(UiMsg::ToggleTodos);
        assert!(!model.todo_view.full);
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(None)));
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        session.todos.clear();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        assert!(!model.todo_view.full);
        model.view().unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(todo_session(1))));
        assert!(!model.todo_view.full);
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(todo_session(2))));
        assert!(!model.todo_view.full);
        assert_eq!(model.todo_view.scroll, 0);
    }

    #[test]
    fn todo_picker_precedence_and_resize_preserve_usable_layout() {
        use tuirealm::event::{Key, KeyModifiers};
        let mut model = todo_model();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(todo_session(20))));
        model.update(UiMsg::OpenPicker(PickerKind::Help));
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        assert!(!model.todo_view.full);
        send_key(&mut model, Key::Esc);
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        for _ in 0..100 {
            send_key(&mut model, Key::PageDown);
        }
        assert!(model.todo_view.scroll > 0);
        model.terminal.as_mut().unwrap().width = 120;
        model.terminal.as_mut().unwrap().screen_height = Some(100);
        model.view().unwrap();
        assert_eq!(model.todo_view.scroll, 0);
        paste_text(&mut model, "first\nsecond\nthird");
        for height in 1..18 {
            model.terminal.as_mut().unwrap().screen_height = Some(height);
            model.view().unwrap();
            assert!(model.terminal.as_ref().unwrap().last_height <= height);
            assert_eq!(model.composer_text(), "first\nsecond\nthird");
            let metrics = model.todo_layout_metrics(120, height, 100);
            let areas = Model::<FakeTerminal>::layout_areas(
                ratatui::layout::Rect::new(0, 0, 120, height),
                metrics,
            );
            assert!(areas.todos.bottom() <= areas.composer.y);
            assert!(areas.composer.bottom() <= areas.status.y);
            if height >= 8 {
                assert!(areas.stream.height >= MIN_STREAM_HEIGHT);
                assert!(areas.composer.height >= MIN_COMPOSER_HEIGHT);
                assert!(areas.status.height >= STATUS_HEIGHT);
            }
        }
    }

    #[test]
    fn todo_full_paging_reaches_last_description_and_focus_view_is_compact() {
        use tuirealm::event::{Key, KeyModifiers};
        let mut model = todo_model();
        let session = todo_session(20);
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        model.view().unwrap();
        let text = |model: &Model<FakeTerminal>| {
            let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
            (0..buffer.area.height)
                .map(|y| buffer_row_string(buffer, y))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(text(&model).contains("15 hidden"));
        assert!(!text(&model).contains("Task 05"));
        send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
        let mut seen_last = false;
        for _ in 0..100 {
            model.view().unwrap();
            seen_last |= text(&model).contains("Task 19");
            let before = model.todo_view.scroll;
            send_key(&mut model, Key::PageDown);
            if model.todo_view.scroll == before {
                break;
            }
        }
        assert!(seen_last);
    }

    #[test]
    fn streaming_snapshot_updates_live_projection_without_committed_history() {
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        session
            .turns
            .push(assistant_turn("partial", TurnStatus::Streaming));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.projection.committed_line_count, 1);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "\n⏺ partial"
        );
        assert_eq!(
            normalize_rendered_text(
                &model
                    .app
                    .state(&Id::Stream)
                    .unwrap()
                    .unwrap_single()
                    .unwrap_string()
            ),
            "\n⏺ partial"
        );
    }

    #[test]
    fn streaming_snapshot_renders_thinking_items_in_live_projection() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_thinking(
            "I think",
            "answer",
            TurnStatus::Streaming,
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(
            model.projection.live_text.as_str(),
            "⠋ Thought: I think\n\n⏺ answer"
        );
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String("⠋ Thought: I think\n\n⏺ answer".to_string())
        );
    }

    #[test]
    fn streaming_snapshot_sanitizes_live_projection() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            "safe\u{1b}[31munsafe",
            TurnStatus::Streaming,
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "⏺ safeunsafe"
        );
    }

    #[test]
    fn finalized_assistant_snapshot_without_terminal_commits_stable_projection() {
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        session
            .turns
            .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.projection.committed_line_count, 4);
        assert_eq!(model.projection.live_text.as_str(), "");
    }

    #[test]
    fn finalized_snapshot_commits_history_through_terminal() {
        let terminal = FakeTerminal::default();
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 2);
        assert_eq!(model.projection.committed_line_count, 2);
    }

    #[test]
    fn new_session_snapshot_resets_stale_committed_cursor_state() {
        let mut old_session = Session::default();
        old_session
            .turns
            .push(assistant_turn("old", TurnStatus::Finalized));
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("fresh", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(old_session);
        model.projection.committed_line_count = 5;
        model.projection.live_text = SafeText::from_raw("stale");

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 1);
        assert_eq!(model.projection.live_text.as_str(), "");
    }

    #[test]
    fn empty_new_session_clears_previous_stream_content() {
        let mut old_session = Session::default();
        old_session
            .turns
            .push(assistant_turn("old", TurnStatus::Finalized));
        let new_session = Session::default();
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.apply_session_snapshot(old_session);
        model.apply_session_snapshot(new_session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(model.projection.live_text.as_str(), "");
    }

    #[test]
    fn waiting_input_grows_scrolls_and_shrinks_the_rendered_viewport() {
        let terminal = FakeTerminal {
            screen_height: Some(12),
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        let mut session = Session::default();
        session.turns.push(user_turn("ok"));
        session
            .turns
            .push(assistant_turn("Ready when you are.", TurnStatus::Finalized));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.view().unwrap();
        let minimum = model.terminal.as_ref().unwrap().last_height;
        let committed = model.projection.committed_line_count;
        let id = session.create_pending_user_turn(UserMessage::new("k"));
        session.mark_user_turn_ready(id).unwrap();
        session.select_ready_user_turns();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.view().unwrap();
        let terminal = model.terminal.as_ref().unwrap();
        assert!(terminal.last_height > minimum);
        assert!(
            terminal
                .buffer
                .as_ref()
                .unwrap()
                .content()
                .chunks(80)
                .any(|row| row
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("> k"))
        );
        assert_eq!(model.projection.committed_line_count, committed);

        let Turn::User(user) = session.turns.last_mut().unwrap() else {
            unreachable!()
        };
        user.items[0].text = (0..20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.view().unwrap();
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 12);
        assert!(
            terminal
                .buffer
                .as_ref()
                .unwrap()
                .content()
                .chunks(80)
                .any(|row| row
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .contains("> line 19"))
        );
        assert_eq!(model.projection.committed_line_count, committed);

        session.mark_submitting_user_turns_done(&[id]).unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        model.view().unwrap();
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, minimum);
        let history: Vec<_> = terminal
            .inserted
            .iter()
            .flatten()
            .map(ToString::to_string)
            .collect();
        for n in 0..20 {
            assert_eq!(
                history
                    .iter()
                    .filter(|line| line.trim() == format!("> line {n}"))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn waiting_viewport_reflows_on_resize_and_reserves_controls_until_rejection() {
        let terminal = FakeTerminal {
            screen_height: Some(24),
            width: 40,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        let mut session = Session::default();
        session.turns.push(user_turn("ok"));
        let id = session.create_pending_user_turn(UserMessage::new(
            "a long message that must wrap across several rows in a narrow terminal\nlast",
        ));
        session.start_user_turn_materialization(id).unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.view().unwrap();
        let wide_height = model.terminal.as_ref().unwrap().last_height;
        model.terminal.as_mut().unwrap().width = 20;
        model.view().unwrap();
        assert!(model.terminal.as_ref().unwrap().last_height > wide_height);
        assert!(model.projection.live_text.as_str().contains("> last"));

        model.terminal.as_mut().unwrap().screen_height = Some(12);
        model.composer_changed(3);
        model.open_picker(PickerKind::Help);
        model.view().unwrap();
        assert_eq!(model.terminal.as_ref().unwrap().last_height, 12);
        assert!(model.projection.live_text.as_str().contains("> last"));
        assert!(activity_text(&model).contains("Reading files"));
        assert_eq!(model.projection.committed_line_count, 1);

        model.close_picker();
        model.composer_changed(1);
        session.reject_user_turn(id).unwrap();
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        model.view().unwrap();
        assert!(model.terminal.as_ref().unwrap().last_height < 12);
        assert!(model.projection.live_text.as_str().is_empty());
        assert_eq!(model.projection.committed_line_count, 1);
        let history: Vec<_> = model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .map(ToString::to_string)
            .collect();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].trim(), "> ok");
    }

    #[test]
    fn finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails() {
        let terminal = FakeTerminal {
            fail_insert: true,
            screen_height: Some(12),
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hi", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.committed_line_count, 0);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "⏺ hi"
        );
        model.view().unwrap();
        assert_eq!(model.projection.committed_line_count, 0);
        model.terminal.as_mut().unwrap().fail_insert = false;
        model.view().unwrap();
        model.view().unwrap();
        assert_eq!(model.terminal.as_ref().unwrap().inserted.len(), 1);
        assert_eq!(model.projection.committed_line_count, 1);
    }

    #[test]
    fn snapshot_handling_uses_terminal_width_for_stream_lines() {
        let terminal = FakeTerminal {
            width: 10,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);

        assert_eq!(model.projection.live_text.as_str(), "");
        assert_eq!(
            model.app.state(&Id::Stream).unwrap().unwrap_single(),
            tuirealm::state::StateValue::String(String::new())
        );
    }

    #[test]
    fn streaming_text_tick_updates_activity_without_replanning_projection() {
        let terminal = FakeTerminal {
            width: 80,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("partial", TurnStatus::Streaming));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        let live_text_before = model.projection.live_text.clone();
        let committed_before = model.projection.committed_line_count;

        model.tick();

        assert_eq!(activity_text(&model), "⠙ working...");
        assert_eq!(model.projection.live_text, live_text_before);
        assert_eq!(model.projection.committed_line_count, committed_before);
    }

    #[test]
    fn running_thinking_tick_replans_projection_on_throttled_spinner_tick() {
        let terminal = FakeTerminal {
            width: 80,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Reasoning(ReasoningItem::new(
                "checking files",
                ReasoningItemStatus::Running,
            ))],
        ));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        let live_text_before = model.projection.live_text.clone();

        model.tick();

        assert_eq!(model.projection.live_text, live_text_before);

        model.tick();

        assert_ne!(model.projection.live_text, live_text_before);
        assert!(
            model
                .projection
                .live_text
                .as_str()
                .contains("checking files")
        );
    }

    #[test]
    fn flush_stable_uncommitted_lines_use_same_projection_params_as_live_render() {
        let theme = crate::ui::theme::dracula_theme();
        let terminal = FakeTerminal {
            width: 10,
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn("hello"));
        let mut model =
            Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

        model.apply_session_snapshot(session);
        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(line_texts(&terminal.inserted[0]), ["> hello   "]);
        assert_eq!(terminal.inserted[0][0].style, theme.user_block);
        assert_eq!(
            first_span_style(&terminal.inserted[0][0]),
            theme.user_block_text
        );
    }

    #[test]
    fn representative_session_history_matches_previously_streamed_stable_lines() {
        let theme = crate::ui::theme::dracula_theme();
        let terminal = FakeTerminal {
            width: 60,
            last_height: 24,
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(user_turn(
            "Fix the failing auth tests and explain what changed.",
        ));
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Reasoning(ReasoningItem::new(
                    "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                    ReasoningItemStatus::Completed,
                )),
                Item::Tool(ToolItem {
                                        format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,                    id: uuid::Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "bash".to_string(),
                    status: ToolItemStatus::Failed,
                    input: "pnpm test auth".to_string(),
                    output: (Some("FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)),
                }),
                Item::Tool(ToolItem {
                                        format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,                    id: uuid::Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "apply_patch".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "session guard".to_string(),
                    output: (Some("- reject before optional auth\n+ allow optional auth routes\n context line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)),
                }),
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: "Fixed. Optional-session routes no longer reject requests before checking auth.".to_string(),
                }),
            ],
        ));
        let mut model =
            Model::new_test(ModelOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

        model.apply_session_snapshot(session.clone());
        let streamed_stable_lines =
            line_texts(&render_session_lines_with_style(&session, &theme, 60).lines);

        model.terminal.as_mut().unwrap().fail_insert = false;
        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(line_texts(&terminal.inserted[0]), streamed_stable_lines);
    }

    #[test]
    fn composer_changed_replans_latest_session_without_new_snapshot() {
        let terminal = FakeTerminal {
            last_height: 8,
            fail_insert: true,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            "one\ntwo\nthree\nfour\nfive",
            TurnStatus::Finalized,
        ));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        assert_eq!(model.projection.committed_line_count, 0);

        model.terminal.as_mut().unwrap().fail_insert = false;

        model.update(UiMsg::ComposerChanged(4));

        assert_eq!(model.projection.committed_line_count, 5);
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 5);
    }

    #[test]
    fn composer_changed_does_not_commit_streaming_partial_tail() {
        let terminal = FakeTerminal {
            last_height: 5,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.update(UiMsg::ComposerChanged(3));

        assert_eq!(model.projection.committed_line_count, 1);
        assert_eq!(
            normalize_rendered_text(model.projection.live_text.as_str()),
            "  partial"
        );
    }

    #[test]
    fn restore_flushes_stable_uncommitted_lines() {
        let terminal = FakeTerminal {
            fail_insert: true,
            last_height: 8,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("one\ntwo", TurnStatus::Finalized));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.terminal.as_mut().unwrap().fail_insert = false;

        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 2);
        assert!(terminal.restored);
    }

    #[test]
    fn restore_does_not_flush_unstable_streaming_partial() {
        let terminal = FakeTerminal {
            fail_insert: true,
            last_height: 8,
            ..FakeTerminal::default()
        };
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.apply_session_snapshot(session);
        model.terminal.as_mut().unwrap().fail_insert = false;

        model.restore_terminal().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        assert_eq!(terminal.inserted[0].len(), 1);
        assert_eq!(
            terminal.inserted[0]
                .iter()
                .map(|line| line.to_string().trim_end().to_string())
                .collect::<Vec<_>>(),
            vec!["⏺ stable".to_string()]
        );
    }

    #[test]
    fn interrupted_session_snapshot_sets_interrupted_status() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("partial", TurnStatus::Interrupted));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.turn, TurnSummary::Interrupted);
        assert_eq!(status_text(&model), "interrupted");
    }

    #[test]
    fn pending_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
        let mut session = Session::default();
        session.create_pending_user_turn(UserMessage::new("hello"));

        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.turn, TurnSummary::Streaming);
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn submitting_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
        let mut session = Session::default();
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        session.mark_user_turn_ready(turn_id).unwrap();
        session.select_ready_user_turns();

        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.turn, TurnSummary::Streaming);
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn awaiting_tool_response_snapshot_sets_active_waiting_status() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            "assistant asks",
            TurnStatus::AwaitingToolResponse,
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));

        assert_eq!(model.turn, TurnSummary::AwaitingToolResponse);
        assert_eq!(activity_text(&model), "awaiting tool response");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn restoration_waits_for_acceptance_and_deduplicates_delivery() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("submitted".into()));
        model.update(UiMsg::SubmitComposer("submitted".into()));
        let Command::Enqueue { submission_id, .. } = rx.try_recv().unwrap() else {
            panic!("enqueue");
        };
        let session_id = uuid::Uuid::new_v4();
        let turn_id = uuid::Uuid::new_v4();
        let event = AgentEvent::UserTurnsRestored {
            session_id,
            turns: vec![RestoredUserTurn {
                turn_id,
                items: vec!["first".into(), "second".into()],
            }],
            failures: vec![],
        };
        model.update(UiMsg::Agent(event.clone()));
        // The Composer is global: delayed delivery still belongs to its original session.
        model.update(UiMsg::Agent(
            AgentEvent::SessionSnapshot(Session::default()),
        ));
        assert_eq!(model.composer_text(), "submitted");
        assert!(rx.try_recv().is_err());
        model.update(UiMsg::Agent(AgentEvent::SubmissionAccepted {
            submission_id,
        }));
        assert_eq!(model.composer_text(), "first\n\nsecond");
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::AcknowledgeRestoration {
                session_id,
                turn_ids: vec![turn_id]
            }
        );
        model.update(UiMsg::Agent(event));
        assert_eq!(model.composer_text(), "first\n\nsecond");
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::AcknowledgeRestoration {
                session_id,
                turn_ids: vec![turn_id]
            }
        );
    }

    #[test]
    fn failed_submission_preserves_draft_before_buffered_restoration() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("new draft".into()));
        model.update(UiMsg::SubmitComposer("new draft".into()));
        let Command::Enqueue { submission_id, .. } = rx.try_recv().unwrap() else {
            panic!("enqueue");
        };
        model.update(UiMsg::Agent(AgentEvent::UserTurnsRestored {
            session_id: uuid::Uuid::new_v4(),
            turns: vec![RestoredUserTurn {
                turn_id: uuid::Uuid::new_v4(),
                items: vec!["old".into()],
            }],
            failures: vec![],
        }));
        model.update(UiMsg::Agent(AgentEvent::SubmissionFailed {
            submission_id,
            error: crate::agent::protocol::AgentError::Other("disk full".into()),
        }));
        assert_eq!(model.composer_text(), "old\n\nnew draft");
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("!".into()));
        assert_eq!(model.composer_text(), "old\n\nnew draft!");
    }

    #[test]
    fn materializing_after_provider_error_still_cancels_and_preserves_draft() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let mut session = Session::default();
        session.create_pending_user_turn(UserMessage::new("@file"));
        let Turn::User(user) = &mut session.turns[0] else {
            panic!("user");
        };
        user.status = UserTurnStatus::Materializing;
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("provider".into()),
        )));
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("newer".into()));
        assert_eq!(model.activity_text(), "Reading files...");
        assert!(model.activity_visible());
        model.update(UiMsg::Interrupt);
        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.composer_text(), "newer");
    }

    #[test]
    fn submission_waits_for_matching_acceptance() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("hello".into()));
        model.update(UiMsg::SubmitComposer("hello".into()));
        let Command::Enqueue { submission_id, .. } = rx.try_recv().unwrap() else {
            panic!("enqueue");
        };
        assert_eq!(model.composer_text(), "hello");
        model.update(UiMsg::Agent(AgentEvent::Error(
            crate::agent::protocol::AgentError::Other("previous provider failed".into()),
        )));
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Paste("ignored".into()));
        assert_eq!(model.composer_text(), "hello");
        model.update(UiMsg::SubmitComposer("duplicate".into()));
        assert!(rx.try_recv().is_err());
        model.update(UiMsg::Agent(AgentEvent::SubmissionAccepted {
            submission_id: uuid::Uuid::new_v4(),
        }));
        assert_eq!(model.composer_text(), "hello");
        model.update(UiMsg::Agent(AgentEvent::SubmissionAccepted {
            submission_id,
        }));
        assert_eq!(model.composer_text(), "");
    }

    #[test]
    fn submit_composer_sends_enqueue_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::Enqueue { message, .. } if message == UserMessage::new("hello")
        ));
        assert_eq!(model.turn, TurnSummary::Streaming);
        assert_eq!(activity_text(&model), "⠋ working...");
        assert_eq!(status_text(&model), "");
        assert!(model.redraw);
    }

    #[test]
    fn submit_composer_preserves_input_and_surfaces_error_when_agent_channel_is_closed() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::SubmitComposer("a".to_string()));

        assert!(!model.quit);
        assert_eq!(model.composer_text(), "a");
        assert_eq!(
            model.turn,
            TurnSummary::Error(AGENT_COMMAND_CHANNEL_CLOSED_ERROR.to_string())
        );
        assert_eq!(
            status_text(&model),
            format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
        );
    }

    #[test]
    fn submit_composer_ignores_empty_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("   \n".to_string()));

        assert!(rx.try_recv().is_err());
        assert_eq!(model.turn, TurnSummary::Idle);
    }

    #[test]
    fn accepted_submit_clears_and_refocuses_composer() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::SubmitComposer("a".to_string()));

        model.update(UiMsg::Agent(AgentEvent::SubmissionAccepted {
            submission_id: model.pending_submission.unwrap(),
        }));
        assert_eq!(model.composer_text(), "");
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(
            model
                .app
                .query(&Id::Composer, Attribute::Focus)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap_flag()
        );
    }

    #[test]
    fn interrupt_sends_cancel_when_work_is_active() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.turn = TurnSummary::Streaming;

        model.update(UiMsg::Interrupt);

        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.turn, TurnSummary::Interrupted);
        assert!(model.redraw);
    }

    #[test]
    fn interrupt_sends_cancel_when_waiting_for_tool_response() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.turn = TurnSummary::AwaitingToolResponse;

        model.update(UiMsg::Interrupt);

        assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
        assert_eq!(model.turn, TurnSummary::Interrupted);
        assert!(model.redraw);
    }

    #[test]
    fn interrupt_idle_empty_sets_timestamp_then_quits_on_second_press() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::Interrupt);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.turn, TurnSummary::Idle);
        assert!(model.last_interrupt.is_some());
        assert!(!model.quit);
        assert!(model.redraw);

        model.update(UiMsg::Interrupt);

        assert!(model.quit);
    }

    #[test]
    fn interrupt_idle_non_empty_composer_clears_text() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        let composer = model.app.get_component_mut(&Id::Composer).unwrap();
        composer.on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));

        model.update(UiMsg::Interrupt);

        assert_eq!(model.composer_text(), "");
        assert!(!model.quit);
    }

    #[test]
    fn validation_model_can_hold_command_sink_and_agent_events_together() {
        let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(4);
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("", TurnStatus::Streaming));
        event_tx
            .try_send(AgentEvent::SessionSnapshot(session))
            .unwrap();

        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_command_sink(command_tx)
                .with_agent_events(AgentEventSource::new(event_rx)),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        assert!(matches!(
            command_rx.try_recv().unwrap(),
            Command::Enqueue { message, .. } if message == UserMessage::new("hello")
        ));
        assert_eq!(model.drain_agent_events(), 1);
        assert_eq!(model.turn, TurnSummary::Streaming);
    }

    #[test]
    fn process_realm_messages_updates_model_without_old_msg_channel() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.process_realm_messages(vec![UiMsg::Tick, UiMsg::Quit]);

        assert!(model.redraw);
        assert!(model.quit);
    }

    #[test]
    fn idle_status_is_blank() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.refresh_activity();
        model.refresh_status();

        assert_eq!(activity_text(&model), "");
        assert_eq!(status_text(&model), "");
    }

    #[test]
    fn composer_height_tracks_text_line_count() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, false, 1),
            3
        );
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());

        assert_eq!(
            Model::<RealmTerminal>::composer_height(model.composer_line_count(), 24, false, 1),
            4
        );
    }

    #[test]
    fn composer_height_uses_available_layout_space() {
        assert_eq!(
            Model::<RealmTerminal>::composer_height(30, 24, false, 1),
            21
        );
    }

    #[test]
    fn composer_height_keeps_minimum_for_small_viewports() {
        assert_eq!(Model::<RealmTerminal>::composer_height(30, 4, false, 1), 3);
    }

    #[test]
    fn layout_metrics_use_full_terminal_height_cap() {
        let metrics = Model::<RealmTerminal>::layout_metrics(30, 0, 10, false, None, 0);

        assert_eq!(metrics.viewport_height, 10);
        assert_eq!(metrics.stream_height, 1);
        assert_eq!(metrics.stream_composer_gap_height, 1);
        assert_eq!(metrics.activity_height, 0);
        assert_eq!(metrics.status_height, 1);
        assert_eq!(metrics.composer_height, 7);
    }

    #[test]
    fn layout_areas_order_stream_composer_status() {
        let metrics = Model::<RealmTerminal>::layout_metrics(2, 0, 10, false, None, 0);
        let areas = Model::<RealmTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
            metrics,
        );

        assert_eq!(areas.stream.y, 0);
        assert_eq!(areas.activity.height, 0);
        assert_eq!(areas.composer.y, areas.stream.bottom() + 1);
        assert_eq!(areas.status.y, areas.composer.bottom());
        assert_eq!(areas.status.bottom(), metrics.viewport_height);
    }

    #[test]
    fn layout_areas_insert_activity_row_while_streaming() {
        let metrics = Model::<RealmTerminal>::layout_metrics(2, 0, 10, true, None, 0);
        let areas = Model::<RealmTerminal>::layout_areas(
            ratatui::layout::Rect::new(0, 0, 80, metrics.viewport_height),
            metrics,
        );

        assert_eq!(areas.stream.y, 0);
        assert_eq!(areas.activity.height, 1);
        assert_eq!(areas.activity.y, areas.stream.bottom() + 1);
        assert_eq!(areas.composer.y, areas.activity.bottom());
        assert_eq!(areas.status.y, areas.composer.bottom());
    }

    #[test]
    fn cursor_visibility_toggles_every_second_tick_for_blinking() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        assert!(model.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(model.cursor_visible);

        model.update(UiMsg::Tick);

        assert!(!model.cursor_visible);
    }

    /// A terminal backed by `ratatui::TestBackend` so that the render closure
    /// is actually invoked in tests.
    struct TestBackendTerminal {
        terminal: ratatui::Terminal<ratatui::backend::TestBackend>,
        inserted: Vec<Vec<Line<'static>>>,
        last_height: u16,
    }

    impl TestBackendTerminal {
        fn new(width: u16, height: u16) -> Self {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
            Self {
                terminal,
                inserted: Vec::new(),
                last_height: height,
            }
        }
    }

    impl MisoTerminal for TestBackendTerminal {
        fn draw<F>(&mut self, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.terminal
                .draw(render)
                .map(|_frame| ())
                .map_err(|e| io::Error::other(e.to_string()))
        }

        fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
        where
            F: FnOnce(&mut Frame<'_>),
        {
            self.last_height = height;
            self.draw(render)
        }

        fn size(&self) -> io::Result<(u16, u16)> {
            let size = self
                .terminal
                .size()
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok((size.width, size.height))
        }

        fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
            self.inserted.push(lines);
            Ok(())
        }

        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn view_calls_draw_with_height_for_exact_height() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        // Height = 1 (stream) + 1 (gap) + 3 (composer minimum) + 1 (status) = 6
        assert_eq!(terminal.last_height, 6);
    }

    #[test]
    fn view_height_grows_with_composer_lines() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        // Insert 3 lines into composer
        for _ in 0..3 {
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
        }

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        // Height = 1 (stream) + 1 (gap) + 6 (composer: 4 lines + separators) + 1 (status) = 9
        assert_eq!(terminal.last_height, 9);
    }

    #[test]
    fn view_height_caps_at_terminal_height() {
        let terminal = TestBackendTerminal::new(80, 10);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        // Insert many lines into composer
        for _ in 0..10 {
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
            let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
                &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                }),
            );
            model.process_realm_messages(msg.into_iter().collect());
        }

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 10);
    }

    #[test]
    fn render_smoke_test_exercises_view_path() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        // The terminal backend should have rendered something; we verify by
        // checking the backend buffer is not empty.
        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        assert!(
            !buffer.content().is_empty(),
            "render buffer should contain rendered output"
        );
    }

    #[test]
    fn run_loop_inserts_startup_banner_before_rendering() {
        let terminal = FakeTerminal {
            last_height: 24,
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.quit = true;

        model.run_loop().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.inserted.len(), 1);
        let inserted = line_texts(&terminal.inserted[0]);
        assert_eq!(inserted[0], "");
        assert!(inserted[1].contains("version: 0.1.0"));
    }

    #[test]
    fn render_includes_stream_status_and_composer_areas() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("hello".to_string()));
        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let buffer = &terminal.terminal.backend().buffer();
        let area = buffer.area();

        // Verify layout: stream at top, then one blank spacer row, then streaming
        // activity, then separator Composer, then plain status.
        assert_eq!(area.width, 80);
        assert_eq!(area.height, 24);

        let spacer_row = buffer_row_string(buffer, 1);
        let activity_row = buffer_row_string(buffer, 2);
        let composer_top_separator_row = buffer_row_string(buffer, 3);

        assert!(spacer_row.trim().is_empty(), "spacer row should be blank");
        assert!(activity_row.contains("working..."));
        assert!(
            composer_top_separator_row
                .trim()
                .chars()
                .all(|ch| ch == '─')
        );
    }

    #[test]
    fn main_view_stays_panel_less_with_separator_composer_and_plain_status() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let buffer = terminal.terminal.backend().buffer();

        let stream_row = buffer_row_string(buffer, 0);
        let spacer_row = buffer_row_string(buffer, 1);
        let composer_top_separator_row = buffer_row_string(buffer, 2);
        let status_row = buffer_row_string(buffer, 5);

        assert!(!stream_row.contains('┌'));
        assert!(!stream_row.contains('│'));
        assert!(spacer_row.trim().is_empty());
        assert!(
            composer_top_separator_row
                .trim()
                .chars()
                .all(|ch| ch == '─')
        );
        assert!(!status_row.contains('┌'));
        assert!(!status_row.contains('│'));
        assert!(!status_row.contains('─'));
    }

    #[test]
    fn rendering_with_picker_replaces_status_area_without_changing_projection() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hello from stream", TurnStatus::Finalized));
        model.apply_session_snapshot(session);
        let before_projection = model.projection.clone();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        assert_eq!(model.projection, before_projection);
        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 12);
        let buffer = &terminal.terminal.backend().buffer();
        let rendered = buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("/help"));
        assert!(rendered.contains("/clear"));
    }

    #[test]
    fn theme_picker_renders_inline_list_rows() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Themes));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 10);
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(rendered.contains("default"));
        assert!(rendered.contains("catppuccin"));
    }

    #[test]
    fn picker_view_grows_status_area_height() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        assert_eq!(terminal.last_height, 12);
    }

    #[test]
    fn status_area_height_is_capped_and_clamped_by_terminal_space() {
        let items = (0..20)
            .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
            .collect::<Vec<_>>();
        let picker = PickerState::new(PickerKind::Commands, items);

        assert_eq!(
            Model::<RealmTerminal>::picker_status_height(24, Some(&picker)),
            10
        );
        assert_eq!(
            Model::<RealmTerminal>::picker_status_height(5, Some(&picker)),
            1
        );
    }

    #[test]
    fn active_picker_hides_status_text_rendering() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.turn = TurnSummary::Streaming;
        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!rendered.contains("streaming"));
        assert!(rendered.contains("/help"));
    }

    #[test]
    fn startup_selection_metadata_is_stored_in_ui_model_state() {
        let model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENROUTER_PROVIDER.to_string(),
                current_model: "moonshotai/kimi-k2.6".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();

        assert_eq!(
            model.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            model.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
    }

    #[test]
    fn model_catalog_includes_the_current_configured_model() {
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: None,
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        assert!(
            model
                .picker
                .as_ref()
                .unwrap()
                .visible_items()
                .into_iter()
                .any(|item| item.value == "custom/model" && item.current)
        );
    }

    #[test]
    fn opening_command_picker_updates_model_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.redraw = false;

        model.update(UiMsg::OpenPicker(PickerKind::Commands));

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Commands)
        );
        assert!(model.redraw);
    }

    #[test]
    fn opening_help_picker_updates_model_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.redraw = false;

        model.update(UiMsg::OpenPicker(PickerKind::Help));

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Help)
        );
        assert!(model.redraw);
    }

    #[test]
    fn opening_file_picker_builds_results_from_current_working_directory() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        write_file(temp.path(), "README.md");
        write_file(temp.path(), ".hidden.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        finish_file_search(&mut model, &["README.md", "src/main.rs"]);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Files);
        assert_eq!(
            picker
                .visible_items()
                .into_iter()
                .map(|item| item.value.as_str())
                .collect::<Vec<_>>(),
            ["README.md", "src/main.rs"]
        );
    }

    #[test]
    fn opening_file_picker_shows_loading_without_scan_completion() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Files);
        assert_eq!(picker.visible_items()[0].label, "scanning files");
    }

    #[test]
    fn selecting_loading_file_picker_row_closes_without_inserting() {
        let temp = TempDir::new().unwrap();
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@");
        assert_eq!(
            model.picker.as_ref().unwrap().visible_items()[0].label,
            "scanning files"
        );
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.composer_text(), "@");
        assert!(model.picker.is_none());
    }

    #[test]
    fn file_reference_search_completion_populates_results() {
        let temp = TempDir::new().unwrap();
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        model.update(UiMsg::FileReferenceSearchFinished {
            generation: 1,
            files: vec![FileReference::from_path("src/main.rs")],
        });

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.selected_item().unwrap().value, "src/main.rs");
    }

    #[test]
    fn closing_file_picker_ignores_late_search_completion() {
        let temp = TempDir::new().unwrap();
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        model.update(UiMsg::PickerClose);
        assert_eq!(
            model
                .active_file_reference_search_generation
                .load(Ordering::Acquire),
            0
        );
        model.update(UiMsg::FileReferenceSearchFinished {
            generation: 1,
            files: vec![FileReference::from_path("src/main.rs")],
        });

        assert!(model.picker.is_none());
    }

    #[test]
    fn search_completion_preserves_current_file_query() {
        let temp = TempDir::new().unwrap();
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        model.update(UiMsg::FilePickerAppend {
            ch: 't',
            line_count: 1,
        });
        model.update(UiMsg::FileReferenceSearchFinished {
            generation: 1,
            files: vec![
                FileReference::from_path("src/main.rs"),
                FileReference::from_path("tests/main.rs"),
            ],
        });

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.query(), "t");
        assert_eq!(picker.selected_item().unwrap().value, "tests/main.rs");
    }

    #[test]
    fn stale_file_reference_search_generation_is_ignored() {
        let temp = TempDir::new().unwrap();
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        model.update(UiMsg::FilePickerAppend {
            ch: 't',
            line_count: 1,
        });
        model.update(UiMsg::FileReferenceSearchFinished {
            generation: 0,
            files: vec![FileReference::from_path("tests/main.rs")],
        });

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.query(), "t");
        assert!(picker.selected_item().is_none());
    }

    #[test]
    fn bare_file_picker_query_shows_results_after_scan_completion() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        finish_file_search(&mut model, &["src/main.rs"]);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.query(), "");
        assert_eq!(picker.selected_item().unwrap().value, "src/main.rs");
    }

    #[test]
    fn file_picker_query_updates_ranked_results() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        write_file(temp.path(), "tests/main.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
        for ch in "tests main".chars() {
            model.update(UiMsg::PickerAppend(ch));
        }

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.query(), "tests main");
        assert_eq!(picker.selected_item().unwrap().value, "tests/main.rs");
    }

    #[test]
    fn pasting_file_reference_query_updates_picker_query_and_results() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        write_file(temp.path(), "tests/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@");
        finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
        paste_text(&mut model, "tests main");

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(model.composer_text(), "@tests main");
        assert_eq!(picker.query(), "tests main");
        assert_eq!(picker.selected_item().unwrap().value, "tests/main.rs");

        model.update(UiMsg::PickerSelect);

        assert_eq!(model.composer_text(), "@tests/main.rs ");
    }

    #[test]
    fn file_picker_append_message_updates_query_and_composer_line_count() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        write_file(temp.path(), "tests/main.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        finish_file_search(&mut model, &["src/main.rs", "tests/main.rs"]);
        model.update(UiMsg::FilePickerAppend {
            ch: 't',
            line_count: 2,
        });

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(model.composer_line_count(), 2);
        assert_eq!(picker.query(), "t");
        assert_eq!(picker.selected_item().unwrap().value, "tests/main.rs");
    }

    #[test]
    fn file_picker_backspace_message_updates_query_and_composer_line_count() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        finish_file_search(&mut model, &["src/main.rs"]);
        model.update(UiMsg::FilePickerAppend {
            ch: 's',
            line_count: 1,
        });
        model.update(UiMsg::FilePickerBackspace {
            line_count: 1,
            trigger_removed: false,
            query_changed: true,
        });

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(model.composer_line_count(), 1);
        assert_eq!(picker.query(), "");
        assert_eq!(picker.selected_item().unwrap().value, "src/main.rs");
    }

    #[test]
    fn deleting_bare_file_reference_trigger_closes_picker() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@");
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Files)
        );

        send_key(&mut model, tuirealm::event::Key::Backspace);

        assert_eq!(model.composer_text(), "");
        assert!(model.picker.is_none());
    }

    #[test]
    fn deleting_newline_after_bare_file_reference_keeps_picker_open() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@");
        send_key_with_modifiers(
            &mut model,
            tuirealm::event::Key::Enter,
            tuirealm::event::KeyModifiers::SHIFT,
        );
        assert_eq!(model.composer_text(), "@\n");

        send_key(&mut model, tuirealm::event::Key::Backspace);

        assert_eq!(model.composer_text(), "@");
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Files)
        );
    }

    #[test]
    fn deleting_newline_after_file_reference_query_preserves_picker_query() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/foo.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@foo");
        finish_file_search(&mut model, &["src/foo.rs"]);
        send_key_with_modifiers(
            &mut model,
            tuirealm::event::Key::Enter,
            tuirealm::event::KeyModifiers::SHIFT,
        );
        assert_eq!(model.composer_text(), "@foo\n");

        send_key(&mut model, tuirealm::event::Key::Backspace);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(model.composer_text(), "@foo");
        assert_eq!(picker.query(), "foo");
        assert_eq!(picker.selected_item().unwrap().value, "src/foo.rs");
    }

    #[test]
    fn backspacing_file_reference_query_with_spaces_updates_query_without_closing() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "tests/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@tests main");
        finish_file_search(&mut model, &["tests/main.rs"]);

        send_key(&mut model, tuirealm::event::Key::Backspace);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(model.composer_text(), "@tests mai");
        assert_eq!(picker.query(), "tests mai");
        assert_eq!(picker.selected_item().unwrap().value, "tests/main.rs");
    }

    #[test]
    fn file_picker_enter_with_no_match_closes_without_submit() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                current_working_directory: temp.path().display().to_string(),
                ..StartupSelectionMetadata::default()
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Files));
        for ch in "zzzz".chars() {
            model.update(UiMsg::PickerAppend(ch));
        }
        assert!(model.picker.as_ref().unwrap().selected_item().is_none());

        model.update(UiMsg::PickerSelect);

        assert!(model.picker.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn agent_mentions_completion_prioritizes_agents_and_disambiguates_files() {
        let mut model = model_with_cwd(std::path::Path::new("."));
        model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
        model.file_references = vec![
            FileReference::from_path("general"),
            FileReference::from_path("general.rs"),
        ];
        let items = model.file_picker_items("gen");
        assert_eq!(items[0].agent_badge, Some(("general".into(), None)));
        assert!(items[1..].iter().all(|item| item.agent_badge.is_none()));
        assert_eq!(
            items
                .iter()
                .map(|item| (item.value.as_str(), item.description.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("general", "agent"),
                ("./general", "file"),
                ("general.rs", "file")
            ]
        );
        let forced = model.file_picker_items("./general");
        assert!(forced.iter().all(|item| item.description == "file"));
        assert!(forced.iter().any(|item| item.value == "./general"));
    }

    #[test]
    fn typed_and_pasted_agent_mentions_submit_the_same_unnormalized_text() {
        for paste in [false, true] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
                command_sink: Some(tx),
                agent_events: None,
                terminal: None,
                theme: crate::ui::theme::default_theme(),
                selection_metadata: StartupSelectionMetadata::default(),
            })
            .unwrap();
            let catalog = Arc::new(crate::agent::definitions::AgentCatalog::default());
            model.set_agent_catalog(catalog.clone());
            let text = "Ask @general about @./general";
            if paste {
                paste_text(&mut model, text);
            } else {
                type_text(&mut model, text);
            }
            model.close_picker();
            send_key(&mut model, tuirealm::event::Key::Enter);
            let Command::Enqueue { message, .. } = rx.try_recv().unwrap() else {
                panic!("expected parent submission")
            };
            assert_eq!(message.content, text);
            let references = crate::agent::file_reference::parse_file_references_with_catalog(
                &message.content,
                Some(&catalog),
            );
            assert!(
                matches!(references.as_slice(), [crate::agent::file_reference::ParsedFileReference::Reference(reference)] if reference.token == "@./general")
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn typed_and_pasted_agent_mentions_select_without_launching() {
        for paste in [false, true] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
                command_sink: Some(tx),
                agent_events: None,
                terminal: None,
                theme: crate::ui::theme::default_theme(),
                selection_metadata: StartupSelectionMetadata::default(),
            })
            .unwrap();
            model.set_agent_catalog(Arc::new(crate::agent::definitions::AgentCatalog::default()));
            type_text(&mut model, "@");
            if paste {
                paste_text(&mut model, "gen");
            } else {
                type_text(&mut model, "gen");
            }
            finish_file_search(&mut model, &["general"]);
            model.update(UiMsg::PickerSelect);
            assert_eq!(model.composer_text(), "@general ");
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn selecting_file_reference_replaces_active_token_without_submitting() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                current_working_directory: temp.path().display().to_string(),
                ..StartupSelectionMetadata::default()
            },
        })
        .unwrap();

        type_text(&mut model, "@sr");
        finish_file_search(&mut model, &["src/main.rs"]);
        model.cursor_visible = false;
        model.update(UiMsg::PickerSelect);
        assert!(model.cursor_visible);
        assert_eq!(model.cursor_tick, 0);

        assert_eq!(model.composer_text(), "@src/main.rs ");
        assert!(model.picker.is_none());
        assert!(
            model
                .app
                .query(&Id::Composer, Attribute::Focus)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap_flag()
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn selecting_file_reference_replaces_complete_multi_word_query() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "tests/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "open @tests main");
        finish_file_search(&mut model, &["tests/main.rs"]);
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.composer_text(), "open @tests/main.rs ");
    }

    #[test]
    fn selecting_file_reference_quotes_whitespace_paths() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "path with space.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@path");
        finish_file_search(&mut model, &["path with space.rs"]);
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.composer_text(), "@\"path with space.rs\" ");
    }

    #[test]
    fn closing_file_reference_picker_without_selection_leaves_query_unchanged() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        let mut model = model_with_cwd(temp.path());

        type_text(&mut model, "@zzzz");
        assert!(model.picker.as_ref().unwrap().selected_item().is_none());
        model.update(UiMsg::PickerClose);

        assert_eq!(model.composer_text(), "@zzzz");
    }

    #[test]
    fn closing_file_picker_preserves_non_file_picker_behavior() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['m', 'o', 'd'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Models)
        );
    }

    #[test]
    fn closing_picker_clears_picker_state_and_redraws() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.redraw = false;

        model.update(UiMsg::PickerClose);

        assert!(model.picker.is_none());
        assert!(model.redraw);
    }

    #[test]
    fn picker_state_changes_do_not_affect_projection_state() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn("hello", TurnStatus::Finalized));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(session);
        let before_projection = model.projection.clone();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.update(UiMsg::PickerClose);

        assert_eq!(model.projection, before_projection);
    }

    #[test]
    fn help_submission_opens_help_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/help".to_string()));

        assert!(rx.try_recv().is_err());
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Help)
        );
    }

    #[test]
    fn clear_submission_sends_new_session_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/clear".to_string()));

        assert_eq!(rx.try_recv().unwrap(), Command::NewSession);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn quit_and_exit_submission_set_quit_without_enqueueing() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut quit_model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        quit_model.update(UiMsg::SubmitComposer("/quit".to_string()));
        assert!(quit_model.quit);
        assert!(rx.try_recv().is_err());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut exit_model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        exit_model.update(UiMsg::SubmitComposer("/exit".to_string()));

        assert!(exit_model.quit);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn model_theme_and_mode_submissions_open_secondary_pickers() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::SubmitComposer("/model".to_string()));
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Models)
        );

        model.update(UiMsg::SubmitComposer("/theme".to_string()));
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Themes)
        );

        model.update(UiMsg::SubmitComposer("/mode".to_string()));
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Modes)
        );
    }

    #[test]
    fn mode_picker_includes_modes_and_starts_on_current_mode() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model
            .selection_metadata
            .modes
            .push(ModeCatalogEntry::new("review", "Review"));
        model.selection_metadata.current_mode = "plan".to_string();

        model.update(UiMsg::OpenPicker(PickerKind::Modes));

        let picker = model.picker.as_ref().unwrap();
        let visible = picker.visible_items();
        assert_eq!(
            visible
                .iter()
                .map(|item| item.value.as_str())
                .collect::<Vec<_>>(),
            ["code", "plan", "review"]
        );
        assert_eq!(picker.selected_item().unwrap().value, "plan");
    }

    #[test]
    fn mode_selection_sends_set_mode_and_waits_for_acknowledgement() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Modes));
        model.update(UiMsg::PickerMoveNext);

        model.update(UiMsg::PickerSelect);

        assert_eq!(rx.try_recv().unwrap(), Command::SetMode("plan".to_string()));
        assert!(model.picker.is_none());
        assert_eq!(model.selection_metadata.current_mode, "code");

        model.update(UiMsg::Agent(AgentEvent::ModeChanged("plan".to_string())));

        assert_eq!(model.selection_metadata.current_mode, "plan");
    }

    #[test]
    fn cycle_mode_sends_next_mode_without_submitting_composer_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::CycleMode);

        assert_eq!(rx.try_recv().unwrap(), Command::SetMode("plan".to_string()));
        assert!(rx.try_recv().is_err());
        assert_eq!(model.selection_metadata.current_mode, "code");
    }

    #[test]
    fn cycle_mode_wraps_around_to_first_mode() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.selection_metadata.current_mode = "plan".to_string();

        model.update(UiMsg::CycleMode);

        assert_eq!(rx.try_recv().unwrap(), Command::SetMode("code".to_string()));
    }

    #[test]
    fn cycle_mode_is_ignored_while_picker_is_open() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Modes));

        model.update(UiMsg::CycleMode);

        assert!(rx.try_recv().is_err());
        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Modes)
        );
    }

    #[test]
    fn command_picker_selection_opens_model_picker_immediately() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['m', 'o', 'd'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Models)
        );
    }

    #[test]
    fn file_reference_search_state_starts_a_new_worker_after_idle_shutdown() {
        let mut state = FileReferenceSearchState::default();

        assert!(state.enqueue(1, PathBuf::from("first")));
        assert!(state.running);
        assert!(!state.enqueue(2, PathBuf::from("latest")));
        assert_eq!(state.take_or_stop(), Some((2, PathBuf::from("latest"))));
        assert!(state.running);
        assert_eq!(state.take_or_stop(), None);
        assert!(!state.running);

        assert!(state.enqueue(3, PathBuf::from("next")));
        assert_eq!(state.take_or_stop(), Some((3, PathBuf::from("next"))));
    }

    #[test]
    fn file_reference_search_worker_releases_liveness_after_panic() {
        let state = Arc::new(Mutex::new(FileReferenceSearchState::default()));
        assert!(state.lock().unwrap().enqueue(1, PathBuf::from("first")));

        let worker_state = state.clone();
        let result = std::panic::catch_unwind(move || {
            let _worker = FileReferenceSearchWorker {
                state: worker_state,
            };
            panic!("simulated file reference scanner panic");
        });

        assert!(result.is_err());
        let mut state = state.lock().unwrap();
        assert!(!state.running);
        assert!(state.enqueue(2, PathBuf::from("replacement")));
    }

    #[test]
    fn command_picker_selection_opens_theme_picker_immediately() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['t', 'h', 'e', 'm', 'e'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            model.picker.as_ref().map(PickerState::kind),
            Some(PickerKind::Themes)
        );
    }

    #[test]
    fn command_picker_selection_transitions_to_read_only_help_picker() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        model.update(UiMsg::PickerSelect);

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Help);
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.query(), "");
        assert!(picker.visible_items().is_empty());

        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerAppend('m'));

        let picker = model.picker.as_ref().unwrap();
        assert_eq!(picker.kind(), PickerKind::Help);
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.query(), "");
        assert!(picker.visible_items().is_empty());

        model.update(UiMsg::PickerSelect);
        assert!(model.picker.is_none());
    }

    #[test]
    fn help_picker_renders_minimal_shortcuts_only() {
        let terminal = TestBackendTerminal::new(80, 24);
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        model.update(UiMsg::OpenPicker(PickerKind::Help));

        model.view().unwrap();

        let terminal = model.terminal.as_ref().unwrap();
        let rendered = terminal
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!rendered.contains("! for bash mode"));
        assert!(rendered.contains("/ for commands"));
        assert!(rendered.contains("@ for file paths"));
        assert!(rendered.contains("? for help menu"));
        assert!(!rendered.contains("/clear"));
        assert!(!rendered.contains("/model"));
    }

    #[test]
    fn unknown_slash_submission_enqueues_as_ordinary_user_text() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::SubmitComposer("/unknown".to_string()));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::Enqueue { message, .. } if message == UserMessage::new("/unknown")
        ));
    }

    #[test]
    fn command_picker_unknown_query_falls_through_to_ordinary_enqueue() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Commands));
        for ch in ['u', 'n', 'k', 'n', 'o', 'w', 'n'] {
            model.update(UiMsg::PickerAppend(ch));
        }
        model.update(UiMsg::PickerSelect);

        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::Enqueue { message, .. } if message == UserMessage::new("/unknown")
        ));
        assert!(model.picker.is_none());
    }

    #[test]
    fn model_selection_sends_set_model() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SetModel("openai/gpt-5.5".to_string())
        );
        assert!(model.picker.is_none());
    }

    #[test]
    fn theme_selection_changes_live_theme_state() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
        assert!(model.picker.is_none());
    }

    #[test]
    fn current_selection_marker_appears_in_model_and_theme_row_data() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(Session::with_settings(CallSettings::with_model(
            "custom/model",
        )));

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        let model_picker = model.picker.as_ref().unwrap();
        let current_model = model_picker
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current_model.value, "custom/model");

        model.apply_theme("catppuccin");
        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        let theme_picker = model.picker.as_ref().unwrap();
        let current_theme = theme_picker
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current_theme.value, "catppuccin");
    }

    #[test]
    fn theme_selection_does_not_send_an_agent_command() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        assert!(rx.try_recv().is_err());
        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
    }

    #[test]
    fn theme_selection_updates_live_component_styles() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerMoveNext);
        model.update(UiMsg::PickerSelect);

        let composer_borders = model
            .app
            .query(&Id::Composer, Attribute::Borders)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_borders();
        let status_style = model
            .app
            .query(&Id::Status, Attribute::Style)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_style();
        let stream_style = model
            .app
            .query(&Id::Stream, Attribute::Style)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_style();

        assert_eq!(composer_borders.color, model.theme.accent);
        assert_eq!(status_style, model.theme.secondary);
        assert_eq!(stream_style, model.theme.primary_bold);
    }

    #[test]
    fn model_picker_select_preserves_current_selection_by_default() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerSelect);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SetModel("custom/model".to_string())
        );
    }

    #[test]
    fn theme_picker_select_preserves_current_selection_by_default() {
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts::test(
            crate::ui::theme::resolve("catppuccin"),
        ))
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Themes));
        model.update(UiMsg::PickerSelect);

        assert_eq!(model.theme, crate::ui::theme::resolve("catppuccin"));
    }

    #[test]
    fn reopening_model_picker_before_snapshot_uses_pending_selection() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        let current = model
            .picker
            .as_ref()
            .unwrap()
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current.value, "openai/gpt-5.5");
        assert_eq!(
            model
                .picker
                .as_ref()
                .and_then(PickerState::selected_item)
                .unwrap()
                .value,
            "openai/gpt-5.5"
        );
    }

    #[test]
    fn failed_model_send_does_not_set_pending_selection() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut model = Model::<RealmTerminal>::new_test(ModelOpts {
            command_sink: Some(tx),
            agent_events: None,
            terminal: None,
            theme: crate::ui::theme::default_theme(),
            selection_metadata: StartupSelectionMetadata {
                skills: Arc::default(),
                provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
                current_model: "custom/model".to_string(),
                current_theme: "default".to_string(),
                current_working_directory: ".".to_string(),
                modes: vec![
                    ModeCatalogEntry::new("code", "Code"),
                    ModeCatalogEntry::new("plan", "Plan"),
                ],
                current_mode: "code".to_string(),
                file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            },
        })
        .unwrap();

        model.update(UiMsg::OpenPicker(PickerKind::Models));
        model.update(UiMsg::PickerMovePrevious);
        model.update(UiMsg::PickerSelect);
        model.update(UiMsg::OpenPicker(PickerKind::Models));

        let current = model
            .picker
            .as_ref()
            .unwrap()
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current.value, "custom/model");
    }
    #[test]
    fn shell_approval_replaces_composer_and_sends_only_approval_commands() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let first_id = uuid::Uuid::new_v4();
        let second_id = uuid::Uuid::new_v4();
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::AwaitingToolResponse,
            vec![
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: first_id,
                    source_sha256: None,
                    provider_item_id: None,
                    call_id: None,
                    name: "shell".to_string(),
                    status: ToolItemStatus::AwaitingApproval,
                    input: r#"{"command":"printf first","timeout_ms":50}"#.to_string(),
                    output: None,
                }),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    id: second_id,
                    source_sha256: None,
                    provider_item_id: None,
                    call_id: None,
                    name: "shell".to_string(),
                    status: ToolItemStatus::AwaitingApproval,
                    input: r#"{"command":"printf second"}"#.to_string(),
                    output: None,
                }),
            ],
        ));
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(
            ApprovalBatch {
                calls: vec![
                    ApprovalCall {
                        tool_item_id: first_id,
                        name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf first".to_string(),"timeout_ms":50,"workspace_root":"/workspace".to_string(),"shell":"/bin/sh".to_string()}) },
                        decision: ApprovalDecision::Awaiting,
                    },
                    ApprovalCall {
                        tool_item_id: second_id,
                        name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf second".to_string(),"timeout_ms":120_000,"workspace_root":"/workspace".to_string(),"shell":"/bin/sh".to_string()}) },
                        decision: ApprovalDecision::Awaiting,
                    },
                ],
            },
        ))));
        model.update(UiMsg::SubmitComposer("must not enqueue".to_string()));
        model.update(UiMsg::ApprovalDecide(0, true));

        assert_eq!(model.app.focus(), Some(&Id::Approval));
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: session.id(),
                command: Box::new(Command::ToolApproval {
                    tool_item_id: first_id,
                    approved: true,
                })
            }
        );
        assert!(rx.try_recv().is_err());

        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(
            ApprovalBatch {
                calls: vec![
                    ApprovalCall {
                        tool_item_id: first_id,
                        name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf first".to_string(),"timeout_ms":50,"workspace_root":"/workspace".to_string(),"shell":"/bin/sh".to_string()}) },
                        decision: ApprovalDecision::Approved,
                    },
                    ApprovalCall {
                        tool_item_id: second_id,
                        name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf second".to_string(),"timeout_ms":120_000,"workspace_root":"/workspace".to_string(),"shell":"/bin/sh".to_string()}) },
                        decision: ApprovalDecision::Denied,
                    },
                ],
            },
        ))));
        model.update(UiMsg::ApprovalConfirm);

        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SessionCommand {
                session_id: session.id(),
                command: Box::new(Command::ExecuteApprovedTools)
            }
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn shell_approval_surface_renders_agent_context_and_warns_once() {
        let terminal = TestBackendTerminal::new(80, 24);
        let tool_item_id = uuid::Uuid::new_v4();
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::AwaitingToolResponse,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_item_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".to_string(),
                status: ToolItemStatus::AwaitingApproval,
                input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
                output: None,
            })],
        ));
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(
            ApprovalBatch {
                calls: vec![ApprovalCall {
                    tool_item_id,
                    name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf hello".to_string(),"timeout_ms":50,"workspace_root":"/agent-workspace".to_string(),"shell":"/bin/agent-shell".to_string()}) },
                    decision: ApprovalDecision::Awaiting,
                }],
            },
        ))));
        model.view().unwrap();
        let first_render = model
            .terminal
            .as_ref()
            .unwrap()
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(first_render.contains("printf hello"));
        assert!(first_render.contains("Timeout: 50 ms"));
        assert!(first_render.contains("Workspace Root: /agent-workspace"));
        assert!(first_render.contains("Shell: /bin/agent-shell -c"));
        assert!(first_render.contains("run unsandboxed"));

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session)));
        model.update(UiMsg::Tick);
        model.view().unwrap();
        let second_render = model
            .terminal
            .as_ref()
            .unwrap()
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(second_render.contains("run unsandboxed"));

        let mut next_batch = model.approval_batch.clone().unwrap();
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(None)));
        next_batch.calls[0].tool_item_id = uuid::Uuid::new_v4();
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(next_batch))));
        model.view().unwrap();
        let later_batch_render = model
            .terminal
            .as_ref()
            .unwrap()
            .terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!later_batch_render.contains("run unsandboxed"));
    }

    #[test]
    fn shell_output_is_ignored_after_the_tool_settles() {
        let tool_id = uuid::Uuid::new_v4();
        let shell_item = |status, output: Option<String>| {
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".to_string(),
                status,
                input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
                output: output.map(|text| crate::agent::types::fixture_tool_result(status, text)),
            })
        };
        let mut running = Session::default();
        running.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![shell_item(ToolItemStatus::Running, None)],
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(running)));
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "hello".into(),
                data: None,
            },
        }));
        assert!(model.shell_output.contains_key(&tool_id));
        assert!(model.shell_output_projection_dirty);
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "hello again".into(),
                data: None,
            },
        }));
        assert!(model.shell_output_projection_dirty);
        model.view().unwrap();
        assert!(!model.shell_output_projection_dirty);

        let mut settled = Session::default();
        settled.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![shell_item(
                ToolItemStatus::Completed,
                Some("hello".to_string()),
            )],
        ));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(settled)));
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "late".into(),
                data: None,
            },
        }));

        assert!(!model.shell_output.contains_key(&tool_id));
    }
    #[test]
    fn generic_progress_is_coalesced_and_ignored_after_settlement() {
        let tool_id = uuid::Uuid::new_v4();
        let shell_item = |status, output: Option<String>| {
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "remote_action".to_string(),
                status,
                input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
                output: output.map(|text| crate::agent::types::fixture_tool_result(status, text)),
            })
        };
        let mut running = Session::default();
        running.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![shell_item(ToolItemStatus::Running, None)],
        ));
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();

        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(running)));
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "hello".into(),
                data: Some(Box::new(serde_json::json!({"chunks": []}))),
            },
        }));
        assert_eq!(
            model.shell_output[&tool_id],
            vec![crate::agent::shell::ShellOutputChunk::Stdout(
                "hello".into()
            )]
        );
        assert!(model.shell_output_projection_dirty);
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "hello again".into(),
                data: None,
            },
        }));
        assert!(model.shell_output_projection_dirty);
        model.view().unwrap();
        assert!(!model.shell_output_projection_dirty);

        let mut settled = Session::default();
        settled.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![shell_item(
                ToolItemStatus::Completed,
                Some("hello".to_string()),
            )],
        ));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(settled)));
        model.update(UiMsg::Agent(AgentEvent::ToolProgress {
            tool_item_id: tool_id,
            progress: crate::tool::context::ToolProgress {
                text: "late".into(),
                data: None,
            },
        }));

        assert!(!model.shell_output.contains_key(&tool_id));
    }
    fn present_question<T: MisoTerminal>(
        model: &mut Model<T>,
    ) -> crate::agent::protocol::QuestionId {
        let id = crate::agent::protocol::QuestionId {
            session_id: model
                .latest_session
                .as_ref()
                .map_or(uuid::Uuid::nil(), Session::id),
            tool_item_id: uuid::Uuid::new_v4(),
        };
        let request = serde_json::from_value(serde_json::json!({"questions":[{"id":"a","question":"Choose language", "options":[{"label":"Rust"}]}]})).unwrap();
        model.update(UiMsg::Agent(AgentEvent::Question(
            crate::agent::protocol::QuestionEvent::Presented { id, request },
        )));
        id
    }

    fn question_key<T: MisoTerminal>(model: &mut Model<T>, code: tuirealm::event::Key) {
        let msg = model.app.get_component_mut(&Id::Question).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code,
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
    }

    #[test]
    fn root_question_is_visible_during_child_inspection_and_restores_focus() {
        let mut model = Model::new_test(ModelOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ))
        .unwrap();
        let root = Session::default();
        model.apply_session_snapshot(root.clone());
        model.inspector = Some(crate::ui::realm::agents::Inspector {
            session_id: uuid::Uuid::new_v4(),
            scroll: 0,
        });
        model.app.active(&Id::AgentInspector).unwrap();
        let id = present_question(&mut model);
        model.view().unwrap();
        assert_eq!(model.app.focus(), Some(&Id::Question));
        let buffer = &model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        assert!(
            buffer
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .contains("Choose language")
        );
        model.update(scoped(
            root.id(),
            root.id(),
            AgentEvent::Question(QuestionEvent::Completed { id }),
        ));
        assert_eq!(model.app.focus(), Some(&Id::AgentInspector));
        model.view().unwrap();
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    }

    #[test]
    fn closing_picker_preserves_question_focus_and_resets_cursor() {
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        present_question(&mut model);
        model.open_picker(PickerKind::Commands);
        assert!(model.picker.is_some());
        model.cursor_visible = false;
        model.cursor_tick = 3;

        model.close_picker();

        assert!(model.picker.is_none());
        assert_eq!(model.app.focus(), Some(&Id::Question));
        assert!(model.cursor_visible);
        assert_eq!(model.cursor_tick, 0);
    }

    #[test]
    fn question_focus_preserves_composer_and_approval_decisions() {
        use crate::agent::protocol::QuestionEvent;
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(todo_session(20));
        model.update(UiMsg::ToggleTodos);
        model.todo_view.scroll = 5;
        send_key(&mut model, tuirealm::event::Key::Char('x'));
        let id = present_question(&mut model);
        assert_eq!(model.app.focus(), Some(&Id::Question));
        assert_eq!(model.composer_text(), "x");
        model.update(UiMsg::ToggleTodos);
        model.update(UiMsg::PageTodos(true));
        question_key(&mut model, tuirealm::event::Key::PageDown);
        assert!(model.todo_view.full);
        assert_eq!(model.todo_view.scroll, 5);
        let batch = ApprovalBatch {
            calls: vec![ApprovalCall {
                tool_item_id: uuid::Uuid::new_v4(),
                name: "shell".into(),
                request: crate::tool::ToolApproval {
                    title: "Run".into(),
                    details: serde_json::json!({}),
                },
                decision: ApprovalDecision::Approved,
            }],
        };
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(Some(batch.clone()))));
        assert_eq!(model.app.focus(), Some(&Id::Question));
        model.update(UiMsg::Agent(AgentEvent::Question(
            QuestionEvent::Completed { id },
        )));
        assert_eq!(model.app.focus(), Some(&Id::Approval));
        assert_eq!(model.approval_batch, Some(batch));
        model.update(UiMsg::Agent(AgentEvent::ApprovalBatch(None)));
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert_eq!(model.composer_text(), "x");
    }

    #[test]
    fn question_focus_survives_delayed_composer_acknowledgment() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        model.update(UiMsg::SubmitComposer("sent".into()));
        let submission_id = model.pending_submission.unwrap();
        present_question(&mut model);
        model.update(UiMsg::Agent(AgentEvent::SubmissionAccepted {
            submission_id,
        }));
        assert_eq!(model.app.focus(), Some(&Id::Question));
    }

    #[test]
    fn question_submission_is_correlated_locked_and_retained_on_failure() {
        use crate::agent::protocol::{AgentError, QuestionEvent, QuestionResponse};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let id = present_question(&mut model);
        question_key(&mut model, tuirealm::event::Key::Tab);
        question_key(&mut model, tuirealm::event::Key::Char('é'));
        question_key(&mut model, tuirealm::event::Key::Enter);
        let Command::QuestionResponse(response) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(response.id, id);
        model.update(UiMsg::QuestionReply(response.clone()));
        assert!(rx.try_recv().is_err());
        let stale = crate::agent::protocol::QuestionId {
            tool_item_id: uuid::Uuid::new_v4(),
            ..id
        };
        model.update(UiMsg::Agent(AgentEvent::Question(
            QuestionEvent::Completed { id: stale },
        )));
        assert_eq!(model.app.focus(), Some(&Id::Question));
        model.update(UiMsg::Agent(AgentEvent::Question(QuestionEvent::Failed {
            id,
            error: AgentError::Other("save failed".into()),
        })));
        assert_eq!(
            Composer::text_from_state(model.app.state(&Id::Question).unwrap()).unwrap(),
            "é"
        );
        question_key(&mut model, tuirealm::event::Key::Enter);
        assert!(
            matches!(rx.try_recv().unwrap(), Command::QuestionResponse(QuestionResponse { id: actual, .. }) if actual == id)
        );
        model.update(UiMsg::Agent(AgentEvent::Question(
            QuestionEvent::Completed { id },
        )));
        assert_eq!(model.app.focus(), Some(&Id::Composer));
    }

    #[test]
    fn question_disconnect_preserves_drafts_without_success_or_quit() {
        let (events, receiver) = tokio::sync::mpsc::channel(4);
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.agent_events = Some(AgentEventSource::new(receiver));
        present_question(&mut model);
        question_key(&mut model, tuirealm::event::Key::Tab);
        question_key(&mut model, tuirealm::event::Key::Char('x'));
        drop(events);
        model.drain_agent_events();
        assert!(!model.quit);
        assert_eq!(model.app.focus(), Some(&Id::Question));
        assert!(matches!(model.turn, TurnSummary::Error(_)));
        assert_eq!(
            Composer::text_from_state(model.app.state(&Id::Question).unwrap()).unwrap(),
            "x"
        );
        question_key(&mut model, tuirealm::event::Key::Esc);
        assert!(model.active_question.is_some());
        question_key(&mut model, tuirealm::event::Key::Esc);
        assert!(model.active_question.is_none());
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(matches!(model.turn, TurnSummary::Error(_)));
        model.interrupt();
        model.interrupt();
        assert!(model.quit);
    }

    #[test]
    fn session_render_cache_tracks_content_width_and_theme_but_not_height_or_idle_ticks() {
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme())
                .with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        let mut session = Session::default();
        session.create_pending_user_turn(UserMessage::new("Cache me"));
        model.apply_session_snapshot(session.clone());
        let built = model.projection_builds;
        for _ in 0..3 {
            model.tick();
            model.view().unwrap();
        }
        model.composer_changed(3);
        model.terminal.as_mut().unwrap().screen_height = Some(12);
        model.view().unwrap();
        assert_eq!(model.projection_builds, built);
        model.terminal.as_mut().unwrap().width = 30;
        model.view().unwrap();
        assert_eq!(model.projection_builds, built + 1);
        model.apply_theme("catppuccin");
        model.view().unwrap();
        assert_eq!(model.projection_builds, built + 2);
        model.shell_output_projection_dirty = true;
        model.view().unwrap();
        assert_eq!(model.projection_builds, built + 3);
        session.create_pending_user_turn(UserMessage::new("New content"));
        model.apply_session_snapshot(session);
        assert_eq!(model.projection_builds, built + 4);
        let mut thinking = Session::default();
        thinking.turns.push(assistant_turn_with_thinking(
            "Thinking",
            "",
            TurnStatus::Streaming,
        ));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(thinking)));
        let built = model.projection_builds;
        let old = model.projection.live_text.clone();
        model.tick();
        model.view().unwrap();
        assert_eq!(model.projection_builds, built + 1);
        assert_ne!(model.projection.live_text, old);
    }

    #[test]
    fn question_disconnect_unlocks_pending_reply_for_local_ctrl_c_dismissal() {
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (events, receiver) = tokio::sync::mpsc::channel(4);
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(commands),
        )
        .unwrap();
        model.agent_events = Some(AgentEventSource::new(receiver));
        present_question(&mut model);
        question_key(&mut model, tuirealm::event::Key::Enter);
        assert!(model.question_submitted);
        assert!(matches!(rx.try_recv(), Ok(Command::QuestionResponse(_))));
        drop(rx);
        drop(events);
        model.drain_agent_events();
        assert!(!model.question_submitted);
        let message = model.app.get_component_mut(&Id::Question).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('c'),
                modifiers: tuirealm::event::KeyModifiers::CONTROL,
            }),
        );
        model.process_realm_messages(message.into_iter().collect());
        assert!(model.active_question.is_none());
        assert_eq!(model.app.focus(), Some(&Id::Composer));
        assert!(matches!(model.turn, TurnSummary::Error(_)));
    }

    #[test]
    fn question_panel_keeps_history_visible_during_resizing_and_updates() {
        let terminal = FakeTerminal {
            screen_height: Some(24),
            ..FakeTerminal::default()
        };
        let mut model = Model::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
        )
        .unwrap();
        let mut session = todo_session(20);
        session.create_pending_user_turn(UserMessage::new("Visible history"));
        model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
        let id = present_question(&mut model);
        for (width, height) in [(80, 24), (30, 24), (30, 12)] {
            model.terminal.as_mut().unwrap().width = width;
            model.terminal.as_mut().unwrap().screen_height = Some(height);
            model.update(UiMsg::Agent(AgentEvent::SessionSnapshot(session.clone())));
            model.update(UiMsg::Tick);
            model.view().unwrap();
            let rendered: String = model
                .terminal
                .as_ref()
                .unwrap()
                .buffer
                .as_ref()
                .unwrap()
                .content
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(rendered.contains("Choose language"));
            assert!(rendered.contains("Visible history"));
            assert_eq!(model.app.focus(), Some(&Id::Question));
        }
        model.update(UiMsg::Agent(AgentEvent::Question(
            crate::agent::protocol::QuestionEvent::Withdrawn { id },
        )));
        assert_eq!(model.app.focus(), Some(&Id::Composer));
    }
    #[test]
    fn question_replacement_session_rejects_obsolete_events() {
        use crate::agent::protocol::QuestionEvent;
        let mut model =
            Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
                .unwrap();
        model.apply_session_snapshot(Session::default());
        let old_id = present_question(&mut model);
        model.apply_session_snapshot(Session::default());
        assert!(model.active_question.is_none());
        let new_id = present_question(&mut model);
        model.update(UiMsg::Agent(AgentEvent::Question(
            QuestionEvent::Withdrawn { id: old_id },
        )));
        model.update(UiMsg::Agent(AgentEvent::Question(QuestionEvent::Failed {
            id: old_id,
            error: crate::agent::protocol::AgentError::Other("stale".into()),
        })));
        assert_eq!(model.active_question, Some(new_id));
        assert_eq!(model.app.focus(), Some(&Id::Question));
    }

    #[test]
    fn question_command_disconnect_and_dismissal_never_send_cancel() {
        use crate::agent::protocol::QuestionEvent;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut model = Model::<RealmTerminal>::new_test(
            ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
        )
        .unwrap();
        let id = present_question(&mut model);
        question_key(&mut model, tuirealm::event::Key::Esc);
        assert!(matches!(
            rx.try_recv().unwrap(),
            Command::QuestionResponse(QuestionResponse {
                reply: crate::agent::question::QuestionReply::Declined {},
                ..
            })
        ));
        assert!(rx.try_recv().is_err());
        model.update(UiMsg::Agent(AgentEvent::Question(
            QuestionEvent::Completed { id },
        )));
        let next = present_question(&mut model);
        drop(rx);
        question_key(&mut model, tuirealm::event::Key::Enter);
        assert_eq!(model.active_question, Some(next));
        assert!(!model.question_submitted);
        assert_eq!(model.app.focus(), Some(&Id::Question));
    }
}
