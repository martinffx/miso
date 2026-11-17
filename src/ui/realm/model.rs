use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::steps::{self, ChecklistMove};
use crate::agent::protocol::AcceptedSubmission;
use crate::agent::protocol::Builtin;
use crate::agent::protocol::{Command, Decision, DecisionRejection};
use crate::agent::protocol::{ProviderEntry, UiPicker};
use crate::agent::protocol::{QuestionId, QuestionResponse};
use crate::agent::types::{PromptFailure, Session};
use crate::config::{ModelId, ProviderKind};
use crate::identity::Same;
use crate::ui::realm::agents::InspectAction;
use crate::ui::realm::components::activity::{ActivityRow, activity_props};
use crate::ui::realm::components::agent_blocks::{AgentBlocks, agent_blocks_props};
use crate::ui::realm::components::composer::COMPOSER_CMD_RESET_CURSOR;
use crate::ui::realm::components::composer::{COMPOSER_LOCKED_ATTR, COMPOSER_SET_TEXT_CURSOR_ATTR};
use crate::ui::realm::components::config_prompt::{ConfigMount, ConfigPrompt};
use crate::ui::realm::components::inspector::{AgentInspector, INSPECTOR_CMD_RESET_SCROLL};
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::permission_prompt::{ApprovalMount, PermissionPrompt};
use crate::ui::realm::components::permissions::PermissionsPanel;
use crate::ui::realm::components::prompt::{Clock, system_clock};
use crate::ui::realm::components::question_prompt::{QuestionMount, QuestionPrompt};
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::components::todos::{
    CHECKLIST_CMD_PAGE_DOWN, CHECKLIST_CMD_PAGE_UP, CHECKLIST_CMD_RESET_SCROLL, Checklist,
    checklist_props,
};
use crate::ui::realm::components::{
    COMPOSER_CMD_CLEAR, COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR, COMPOSER_THEME_ATTR, Composer,
    GlobalEvents,
};
use crate::ui::realm::composer_history::ComposerHistory;
use crate::ui::realm::git_probe::{self, GitProbeFn, ProbeSchedule};
use crate::ui::realm::prompts::{AppliedPrompt, ItemState, waiting_sessions};
use crate::ui::realm::slash::{ModeCatalogEntry, PickerKind, render_modal, render_picker_inline};
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{
    AwaitingSubmission, Id, InterruptSource, RealmApp, SubmissionSource, UiMsg,
};
use crate::ui::store::agent::{AGENT_COMMAND_CHANNEL_CLOSED_ERROR, agent_error, agent_gone};
use crate::ui::store::screen::{Base, Keys, PromptKind, Screen, screen};
use crate::ui::store::turn::{
    SessionTurn, SessionTurnMemo, ShownTurn, TurnAction, TurnInputs, TurnOverride, shown_turn,
};
use crate::ui::store::turn::{TurnState, TurnSummary};
use crate::ui::store::ui::{PromptAction, UiAction, phase, terminal_size};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{SessionTurns, TickReprojectionMemo};
use crate::ui::views::banner;
use crate::ui::views::footer::GitSnapshot;
use crate::ui::views::projection::render_session_lines_with_style_and_tick;
use crate::ui::views::{
    Activity, ActivityProps, AgentBlocksView, ChecklistView, InspectorView, PermissionsSources,
    StreamSection, SyncInputs,
};
use layout::{Layout, LayoutInputs};
use pickers::{OpenSources, PickerEffect, PickerInput, Pickers, Preview};
use ratatui::layout::Rect;
use reported_failures::ReportedFailures;
use restorations::Restorations;
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::command::Cmd;
use tuirealm::event::NoUserEvent;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::{AttrValue, Attribute, PropPayload, PropValue};
use tuirealm::subscription::{EventClause, Sub, SubClause};

/// The frame clock: the Tick that draws.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long one animation phase lasts: one spinner frame, one half of the inspector title pulse.
const PHASE_PERIOD: Duration = Duration::from_millis(250);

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

pub struct Model<T: MisoTerminal = RealmTerminal> {
    app: RealmApp,
    terminal: Option<T>,
    /// The seam to the Agent: the Session it publishes (the root Session comes from here,
    /// never from events) and the Commands sent to it.
    agent: Shared<AgentStore>,
    /// Shared UI facts; the terminal size is read into it once per frame.
    ui: Shared<UiStore>,
    #[cfg(test)]
    publisher: Option<crate::ui::store::test_support::LiveFixture>,
    /// The root the last `observe_session` applied: what each named step compares the new root
    /// with (`steps`).
    observed: Option<Session>,
    agents: Shared<super::agents::AgentViews>,
    /// The prompt band: the approval, question and Config prompts (shared with their mounted
    /// components), which one is on screen and the rows it wants.
    band: Band,
    /// The Checklist's wrapped rows, shared with its Component so the layout reads their height.
    checklist_rows: Shared<ChecklistView>,
    /// The agent blocks' view, shared with their Component; the layout reads its height.
    agent_blocks: Shared<AgentBlocksView>,
    /// The Agent Inspector's view, shared with its Component, which owns the scroll.
    inspector: Shared<InspectorView>,
    /// Accepted Composer submissions for this Miso run, across Sessions.
    history: ComposerHistory,
    restorations: Restorations,
    reported_failures: ReportedFailures,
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
    git_probe: Option<GitProbeFn>,
    git_schedule: ProbeSchedule,
    clock: Clock,
    /// When the last frame Tick finished drawing, so Ticks that stacked up behind a slow frame
    /// are merged into it instead of each drawing again.
    last_tick_frame: Option<Instant>,
    quit: bool,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    theme: UiTheme,
    theme_name: String,
    selection_metadata: StartupSelectionMetadata,
    pickers: Pickers,
    background_tx: tokio::sync::mpsc::UnboundedSender<UiMsg>,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    startup_banner_inserted: bool,
}

/// What differs between the runtime Model and a test Model.
struct ModelParts {
    composer: Composer,
    listener_cfg: EventListenerCfg<NoUserEvent>,
    #[cfg(test)]
    publisher: Option<crate::ui::store::test_support::LiveFixture>,
    permission_prompt: PermissionPrompt,
    question_prompt: QuestionPrompt,
    git_probe: Option<GitProbeFn>,
    spawn_file_reference_search: bool,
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
        self.pickers.set_agent_catalog(catalog);
    }

    fn new(opts: ModelOpts<T>) -> io::Result<Self> {
        let parts = ModelParts {
            composer: Composer::with_theme(opts.theme.clone()).with_clock(opts.clock.clone()),
            listener_cfg: Self::event_listener_config(),
            #[cfg(test)]
            publisher: None,
            permission_prompt: PermissionPrompt::new(opts.theme.clone(), opts.clock.clone()),
            question_prompt: QuestionPrompt::new(opts.theme.clone(), opts.clock.clone()),
            git_probe: Some(Arc::new(git_probe::probe) as GitProbeFn),
            spawn_file_reference_search: true,
        };
        Self::build(opts, parts).map_err(|err| io::Error::other(err.to_string()))
    }

    /// The one place a Model is put together; `new` and `new_test` differ only in `parts`.
    fn build(opts: ModelOpts<T>, parts: ModelParts) -> ApplicationResult<Self> {
        let theme_name =
            crate::ui::theme::name_for(&opts.theme, &opts.selection_metadata.current_theme);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui = Shared::<UiStore>::default();
        let pickers = Pickers::new(parts.spawn_file_reference_search, background_tx.clone());
        let composer = parts.composer.with_picker_route(pickers.route());
        let mut model = Self {
            app: Self::app_with_composer(composer, parts.listener_cfg)?,
            terminal: opts.terminal,
            agent: Shared::new(opts.agent),
            ui,
            #[cfg(test)]
            publisher: parts.publisher,
            observed: None,
            agents: Default::default(),
            band: Band::new(parts.permission_prompt, parts.question_prompt),
            checklist_rows: Shared::default(),
            agent_blocks: Shared::default(),
            inspector: Shared::default(),
            history: ComposerHistory::new(),
            restorations: Restorations::default(),
            reported_failures: ReportedFailures::default(),
            stream: Shared::default(),
            root_needs_tick: TickReprojectionMemo::default(),
            session_turn: Shared::default(),
            animation_start: (opts.clock)(),
            composer_line_count: 1,
            git_probe: parts.git_probe,
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            last_tick_frame: None,
            quit: false,
            external_quit: None,
            theme: opts.theme.clone(),
            theme_name,
            selection_metadata: opts.selection_metadata,
            pickers,
            background_tx,
            background_rx,
            startup_banner_inserted: false,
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
                self.agents.clone(),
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
                self.clock.clone(),
                self.theme.clone(),
            )),
            Vec::new(),
        )
    }

    /// Mounts the two prompts. Each is the prompt on screen while it is shown: it draws itself
    /// and takes its keys.
    fn mount_prompts(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Approval,
            Box::new(ApprovalMount(self.band.permission_handle())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::Question,
            Box::new(QuestionMount(self.band.question_handle())),
            Vec::new(),
        )
    }

    fn app_with_composer(
        composer: Composer,
        listener_cfg: EventListenerCfg<NoUserEvent>,
    ) -> ApplicationResult<RealmApp> {
        let mut app: RealmApp = Application::init(listener_cfg);
        app.mount(Id::Composer, Box::new(composer), vec![])?;
        app.mount(
            Id::GlobalEvents,
            Box::new(GlobalEvents),
            Self::global_event_subscriptions(),
        )?;
        app.active(&Id::Composer)?;
        Ok(app)
    }

    fn global_event_subscriptions() -> Vec<Sub<Id, NoUserEvent>> {
        vec![Sub::new(EventClause::Tick, SubClause::Always)]
    }

    /// Terminal input and the frame Tick. Nothing else wakes the UI: the Agent's Session, its
    /// closing and the background channel are read at the start of each frame.
    fn event_listener_config() -> EventListenerCfg<NoUserEvent> {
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
            self.ui.borrow_mut().dispatch(UiAction::Git(snapshot));
        }
        if self.git_schedule.finished()
            && let Some(probe) = self.git_probe.clone()
        {
            self.spawn_git_probe(probe);
        }
    }

    fn disarm_exit(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::Exit(None));
    }

    /// The Activity Row's props as the Row selects them.
    fn activity_row_props(&self) -> ActivityProps {
        activity_props(&self.agent, &self.ui, &self.session_turn)
    }

    fn activity(&self) -> Activity {
        self.activity_row_props().activity()
    }

    /// The root Session the Agent Store pinned this frame; none before the first frame.
    fn root(&self) -> Option<Session> {
        self.agent.borrow().root().cloned()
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

    fn send_agent_command(&self, command: Command) -> bool {
        self.agent.borrow_mut().dispatch(command)
    }

    /// The steps of a frame before its draw, in order: the terminal size, the background results,
    /// then `observe_agent` (the published Session, whether the Agent is gone, then focus).
    /// Nothing wakes the UI for these; the frame Tick reads them. Events handled between frames
    /// see the previous frame's Session.
    fn begin_frame(&mut self) {
        let phase = self.read_phase();
        self.ui.borrow_mut().dispatch(UiAction::Phase(phase));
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
        if !self.agent.borrow().is_closed() || !self.agent.borrow_mut().mark_closed() {
            return;
        }
        self.finish_failed_submission();
        // Unlocks the shown question: a reply sent but never answered would stay locked.
        if let Some(id) = self.band.question_id() {
            self.fail_question(id, AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
        }
        if (self.composer_text().is_empty()
            || crate::command::registry::is_quit(&self.composer_text()))
            && !self.band.question_active()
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
            .observed
            .as_ref()
            .is_some_and(|observed| observed.same(&session))
        {
            return;
        }
        let previous = self.observed.replace(session.clone());
        let previous = previous.as_ref();

        let mut picker_stale = false;
        picker_stale |= self.observe_new_session(previous, &session);
        self.observe_todos(previous, &session);
        picker_stale |= self.observe_agents(previous, &session);
        self.observe_prompts(previous, &session);
        if picker_stale {
            self.refresh_agent_picker();
        }

        self.settle_submission(previous, &session);
        self.insert_restorations(previous, &session);
        self.apply_prompt_failure_step(previous, &session);
        self.observe_error(previous, &session);
        self.release_hold(previous, &session);
    }

    /// A new Session starts with no prompt, no children and no failure on show. Keyed by the
    /// Session id (`PartialEq`): it runs once when the id is replaced, never for a first Session.
    /// The stream section is keyed by the id itself and needs no reset; the Question drafts of
    /// the Sessions before it are forgotten. Returns whether the agent picker listed children
    /// that are gone.
    fn observe_new_session(&mut self, previous: Option<&Session>, session: &Session) -> bool {
        if !steps::new_session(previous, session) {
            return false;
        }
        self.dispatch_turn(TurnAction::Notice(None));
        self.band.forget_other_sessions(session.id());
        let had_children = self.agents.borrow().has_children();
        self.agents.borrow_mut().clear();
        self.dispatch_turn(TurnAction::Hold(None));
        self.dispatch_prompts(PromptAction::Cleared);
        self.show_prompt(None);
        self.sync_focus(true);
        had_children
    }

    /// Collapses the checklist for a new Session or when the todos are cleared, and scrolls it
    /// to the top when they are replaced. The todos compare by value, so a version that leaves
    /// them as they were keeps the scroll.
    fn observe_todos(&mut self, previous: Option<&Session>, session: &Session) {
        match steps::checklist(previous, session) {
            ChecklistMove::Collapse => self.collapse_checklist(),
            ChecklistMove::ResetScroll => self.checklist_command(CHECKLIST_CMD_RESET_SCROLL),
            ChecklistMove::Keep => {}
        }
    }

    /// Reads the children (launch order) and the results the root delivered. Returns whether the
    /// agent picker is stale.
    fn observe_agents(&mut self, previous: Option<&Session>, session: &Session) -> bool {
        let moved = steps::agents(previous, session);
        let mut picker_stale = false;
        if moved.children {
            picker_stale |= self.agents.borrow_mut().sync(session.live().children());
        }
        if moved.delivery {
            picker_stale |= self.agents.borrow_mut().record_delivered_results(session);
        }
        picker_stale
    }

    /// Takes the waiting sessions into the prompt queue when the turns or the children changed,
    /// and shows the head unless it is the one already shown.
    fn observe_prompts(&mut self, previous: Option<&Session>, session: &Session) {
        if steps::prompts(previous, session) {
            self.refresh_prompts();
        }
    }

    /// Settles the awaited submission once its outcome is published. Consuming
    /// `awaiting` is the cursor, so a frame that sees the outcome again does nothing.
    fn settle_submission(&mut self, previous: Option<&Session>, session: &Session) {
        if steps::submission(previous, session) {
            self.apply_submission(session);
        }
    }

    /// Puts the restored user turns in the Composer. It runs after settlement, because
    /// `flush_restorations` waits while a submission is awaited. Each turn is inserted once
    /// (`Restorations`).
    fn insert_restorations(&mut self, previous: Option<&Session>, session: &Session) {
        if steps::restorations(previous, session)
            && self
                .restorations
                .offer(session.id(), session.pending_restorations())
        {
            self.flush_restorations();
        }
    }

    /// Offers a prompt again for each decision or reply the Agent did not apply. The
    /// handled failure pointers are the cursor.
    fn apply_prompt_failure_step(&mut self, previous: Option<&Session>, session: &Session) {
        if !steps::prompt_failures(previous, session) {
            return;
        }
        for (key, failure) in self.reported_failures.prompts(session) {
            match &*failure {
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

    /// Shows new preparation failures, and drops the pending model when the Agent
    /// reports a new error: a rejected model switch leaves the old model in force. The error
    /// itself is shown by the derived turn summary. `handled_error` is the cursor.
    fn observe_error(&mut self, previous: Option<&Session>, session: &Session) {
        let preparation_moved = steps::preparation(previous, session);
        let inputs_moved = steps::turn_inputs(previous, session);
        // A deliberate level-triggered reconcile: it is cheap, and it also settles a switch to the
        // model already in force, which changes no Session slice.
        if self.pending_model().as_ref() == Some(&session.settings().model) {
            self.set_pending_model(None);
        }
        let reported = preparation_moved && self.report_preparation_failures(session);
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
            self.set_pending_model(None);
        }
    }

    /// Releases the Interrupted hold once the turn inputs have changed and the cancelled
    /// turn has settled or the Session no longer says work is active. The Agent keeps draining
    /// the cancelled stream and a delta it publishes derives an active turn, which must not bring
    /// the spinner back. Release is permanent: a later open turn at the same ordinal shows the
    /// spinner.
    fn release_hold(&mut self, previous: Option<&Session>, session: &Session) {
        if !steps::turn_inputs(previous, session) {
            return;
        }
        let Some(ordinal) = self.ui.borrow().select(|state| state.turn.hold) else {
            return;
        };
        if !(TurnState::holds_interrupted(session, ordinal)
            && SessionTurn::of(session).summary.is_active())
        {
            self.dispatch_turn(TurnAction::Hold(None));
        }
    }

    /// Shows the preparation failures of the root and of each child that are new. Returns
    /// whether any was shown.
    fn report_preparation_failures(&mut self, session: &Session) -> bool {
        let messages = self.reported_failures.preparation(session);
        let reported = !messages.is_empty();
        for message in messages {
            self.show_failure(message);
        }
        reported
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

    /// Shows a failure message and keeps it on show across Session versions until the next submit.
    fn show_failure(&mut self, message: String) {
        self.dispatch_turn(TurnAction::Notice(Some(message.clone())));
        self.write_turn(TurnSummary::Error(message));
    }

    /// The post-observe phase: prepares everything `view()` reads. Each frame runs it after
    /// `begin_frame` and before the draw. While an Agent Inspector is open the
    /// root transcript is left alone.
    fn prepare_frame(&mut self) {
        self.band.sync();
        self.band.publish_rows(self.terminal_width());
        if matches!(self.screen().base, Base::Inspector(_)) {
            self.sync_inspector();
            return;
        }
        self.commit_transcript();
    }

    /// Hands the Agent Inspector its props for the terminal's size.
    fn sync_inspector(&mut self) {
        let width = self.terminal_width();
        let props = self
            .agents
            .borrow()
            .inspector_props(width, self.phase(), &self.theme);
        if let Some(props) = props {
            self.inspector.borrow_mut().apply_props(props);
        }
    }

    /// Prepares the views and draws once. A component's draw clamps its own state, so what it
    /// shows needs no second draw.
    fn draw_frame(&mut self) -> io::Result<()> {
        self.begin_frame();
        self.prepare_frame();
        self.view()
    }

    /// Plans the Stream Section and commits newly stable lines to scrollback. Each frame runs it
    /// once, after `begin_frame` and before `view()`. It is memoised on what shapes the plan, so
    /// repeating it replans nothing, and it runs outside `observe_session` because the width, the
    /// inspector and the animation phase change without a publish.
    fn commit_transcript(&mut self) {
        let Some(root) = self.root() else {
            return;
        };
        let session = &root;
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
    fn update(&mut self, msg: UiMsg) {
        self.handle(msg);
        // A summary the event wrote (Ctrl-C) ends work now, whatever the next publish says.
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    fn handle(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::InspectKey(key) => self.inspect_key(key),
            UiMsg::ToggleTodos => {
                if !self.band.prompt_active()
                    && !self.pickers.is_open()
                    && self
                        .root()
                        .is_some_and(|session| !session.todos().is_empty())
                {
                    self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
                    // A toggle starts at the top even if no draw comes between two toggles.
                    self.checklist_command(CHECKLIST_CMD_RESET_SCROLL);
                }
            }
            UiMsg::PageTodos(down) => {
                // The Checklist pages only while expanded and once it has been drawn.
                if !self.band.prompt_active() && !self.pickers.is_open() {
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
            UiMsg::PermissionsClose => self.close_permissions(),
            UiMsg::ConfigClose => self.close_config(),
            UiMsg::ApplyTheme(name) => self.apply_theme(&name),
            UiMsg::Tick => {}
            UiMsg::GitProbeFinished(snapshot) => self.git_probe_finished(snapshot),
            UiMsg::ComposerChanged(line_count) => self.composer_changed(line_count),
            UiMsg::OpenPicker(kind) => self.open_picker(kind),
            UiMsg::HistoryOlder => self.history_older(),
            UiMsg::HistoryNewer { agents_shortcut } => self.history_newer(agents_shortcut),
            UiMsg::PickerAppend(ch) => self.picker_input(PickerInput::Append(ch)),
            UiMsg::PickerBackspace => self.picker_input(PickerInput::Backspace),
            UiMsg::FilePickerAppend { ch, line_count } => {
                self.composer_changed(line_count);
                self.picker_input(PickerInput::Append(ch));
            }
            UiMsg::FilePickerPaste { text, line_count } => {
                self.composer_changed(line_count);
                self.picker_input(PickerInput::Paste(text));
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
                    self.picker_input(PickerInput::Backspace);
                }
            }
            UiMsg::FileReferenceSearchFinished { generation, files } => {
                self.pickers.search_finished(generation, files);
            }
            UiMsg::PickerMoveNext => self.picker_input(PickerInput::Next),
            UiMsg::PickerMovePrevious => self.picker_input(PickerInput::Previous),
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

    /// The Screen for the published Session and the state the Model owns.
    fn screen(&self) -> Screen {
        screen(
            self.root().as_ref(),
            self.agents.borrow().inspected(),
            self.permissions_open(),
            self.band.band(),
        )
    }

    /// Derives who has the keys and gives them the keyboard if they do not have it already. The
    /// one place the keyboard moves. `reassert` gives it again even then: rewriting the
    /// Composer's text rebuilds its input and drops its focus, and the caller just did that.
    fn sync_focus(&mut self, reassert: bool) {
        self.band.sync();
        let target = match self.screen().keys {
            Keys::Prompt(PromptKind::Question) => Id::Question,
            Keys::Prompt(PromptKind::Approval) => Id::Approval,
            Keys::Prompt(PromptKind::Config) => Id::Config,
            Keys::Permissions => Id::Permissions,
            Keys::Inspector => Id::AgentInspector,
            Keys::Composer => Id::Composer,
        };
        if reassert || self.app.focus() != Some(&target) {
            let _ = self.app.active(&target);
        }
    }

    /// Offers question `id` again with `error`, keeping what the user answered.
    fn fail_question(&mut self, id: QuestionId, error: &str) {
        self.dispatch_prompts(PromptAction::Rejected(id.tool_item_id));
        if !self.band.fail_question(id, error) {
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
        if !self.band.accepts_reply(response.id) {
            return;
        }
        let id = response.id;
        let declined = matches!(
            response.reply,
            crate::agent::question::QuestionReply::Declined {}
        );
        if agent_gone(self.agent.borrow().state()) && declined {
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

    /// Whether any submission is awaiting the Agent's answer.
    fn is_awaiting_any(&self) -> bool {
        self.ui.borrow().select(|ui| ui.awaiting.is_some())
    }

    fn is_awaiting(&self, submission_id: uuid::Uuid) -> bool {
        self.ui.borrow().select(|ui| {
            ui.awaiting
                .as_ref()
                .is_some_and(|awaiting| awaiting.id == submission_id)
        })
    }

    /// Ends the wait and unlocks the Composer.
    fn take_awaiting(&mut self) -> Option<AwaitingSubmission> {
        let awaiting = self.ui.borrow().select(|ui| ui.awaiting.clone())?;
        self.ui.borrow_mut().dispatch(UiAction::Awaiting(None));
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
                if !self.band.prompt_active() {
                    self.open_provider_picker(entries);
                }
            }
            AcceptedSubmission::Builtin(Builtin::OpenPicker(picker)) => {
                // A Question or Approval that arrived while the built-in was in
                // flight owns the keys; a picker opened now would hide it.
                if !self.band.prompt_active() {
                    self.open_picker(picker.into());
                }
            }
            AcceptedSubmission::Builtin(Builtin::OpenConfig(providers)) => {
                if !self.band.prompt_active() {
                    self.open_config(providers);
                }
            }
            AcceptedSubmission::Builtin(Builtin::OpenPermissions) => {
                if !self.band.prompt_active() {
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
        if self.is_awaiting_any() {
            return;
        }
        let taken = self.restorations.take();
        if !taken.text.is_empty() {
            let mut text = taken.text.clone();
            let draft = self.composer_text();
            if !draft.is_empty() {
                text.push(draft);
            }
            if !self.replace_composer(&text.join("\n\n"), CursorPlacement::End) {
                self.restorations.undo(taken);
                return;
            }
        }
        for (session_id, turn_ids) in Restorations::done(taken) {
            self.agent
                .borrow_mut()
                .dispatch(Command::AcknowledgeRestoration {
                    session_id,
                    turn_ids,
                });
        }
    }

    /// History keys only apply to a free Composer: not while a submission is
    /// awaited, an approval or question owns the keys, or a picker is open.
    fn history_keys_enabled(&self) -> bool {
        !self.is_awaiting_any() && !self.band.prompt_active() && !self.pickers.is_open()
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
        if self.is_awaiting_any() {
            return;
        }

        if self.band.prompt_active() {
            return;
        }
        self.disarm_exit();
        // A new submission supersedes an earlier interruption or error.
        if matches!(self.activity(), Activity::Interrupted | Activity::Error) {
            self.dispatch_turn(TurnAction::Hold(None));
            self.write_turn(TurnSummary::Idle);
        }
        // Without an Agent to answer, `/quit` is the one built-in the UI can honour.
        if agent_gone(self.agent.borrow().state()) && crate::command::registry::is_quit(&text) {
            self.quit = true;
            return;
        }
        let submission_id = uuid::Uuid::new_v4();
        // The Agent owns what the text means and whether it is acceptable
        // (blank, oversized, blocked Skill); the UI sends it unchanged.
        self.agent.borrow_mut().dispatch(Command::SubmitComposer {
            submission_id,
            text: text.clone(),
        });
        if agent_error(self.agent.borrow().state()).is_some() {
            if crate::command::registry::is_quit(&text) {
                self.quit = true;
            }
            return;
        }
        self.close_picker();
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Awaiting(Some(AwaitingSubmission {
                id: submission_id,
                source,
            })));
        self.dispatch_turn(TurnAction::Notice(None));
        self.set_composer_locked(true);
    }

    /// Derives what is waiting on the user from the latest root and child snapshots and shows
    /// the first prompt, unless it is the one already shown.
    fn refresh_prompts(&mut self) {
        let waiting = self
            .root()
            .map(|root| {
                waiting_sessions(&root, root.live().children().iter().map(|(_, child)| child))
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
        let waiting = self.ui.borrow().select(|ui| ui.prompts.sessions_waiting());
        let agents = self.agents.clone();
        let label = move |id| {
            agents
                .borrow()
                .session_label(id)
                .unwrap_or("Subagent")
                .to_owned()
        };
        match self.band.show(next, label, waiting) {
            BandChange::Hidden { refocus } => {
                if refocus {
                    self.sync_focus(true);
                }
            }
            BandChange::Shown {
                closes_picker,
                collapses_checklist,
            } => {
                // A prompt replaces the composer and has the keyboard, so a picker has nothing
                // to offer.
                if closes_picker {
                    self.close_picker();
                }
                // A new permission prompt resets the checklist to its compact view so the prompt
                // has room; a question leaves it as it is.
                if collapses_checklist {
                    self.collapse_checklist();
                }
                self.sync_focus(true);
            }
        }
    }

    /// Sends the user's decision for a call of the prompt on screen. The agent applies it at
    /// once, so the call is marked sent until a snapshot reflects it.
    fn decide(&mut self, id: crate::agent::types::ItemId, decision: Decision) {
        let Some(command) = self.band.decide(id, decision) else {
            return;
        };
        if self.agent.borrow_mut().dispatch(command) {
            self.dispatch_prompts(PromptAction::Sent(id));
            self.refresh_prompts();
        }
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
        if self.permissions_open() || self.is_awaiting_any() {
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

    /// Opens the Config Prompt in the prompt band, or hands an open one the fresh providers.
    fn open_config(&mut self, providers: Vec<ProviderEntry>) {
        if self.band.config_open() {
            self.band.set_config_providers(providers);
            return;
        }
        self.close_picker();
        let prompt = Shared::new(ConfigPrompt::new(
            self.agent.clone(),
            providers,
            self.selection_metadata.modes.clone(),
            self.theme.clone(),
            self.clock.clone(),
        ));
        if let Err(error) = self.app.mount(
            Id::Config,
            Box::new(ConfigMount(prompt.clone())),
            Vec::new(),
        ) {
            self.write_turn(TurnSummary::Error(error.to_string()));
            return;
        }
        self.band.open_config(prompt);
        self.sync_focus(true);
    }

    fn close_config(&mut self) {
        self.band.close_config();
        let _ = self.app.umount(&Id::Config);
        self.sync_focus(true);
    }

    fn close_permissions(&mut self) {
        if self.app.umount(&Id::Permissions).is_err() {
            return;
        }
        self.sync_focus(true);
    }

    fn inspect_key(&mut self, key: tuirealm::event::KeyEvent) {
        match self.agents.borrow_mut().inspect_key(key) {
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
        // The band `prepare_frame` published for this frame, so the draw does not wrap the prompt again.
        let band = self.screen().prompt;
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        let height = self.ui.borrow().select(terminal_size).1;
        let app = &mut self.app;
        terminal.draw_with_height(height, |frame| {
            let area = frame.area();
            app.view(&Id::AgentInspector, frame, area);
            if area.height > 1 {
                frame.render_widget(
                    Paragraph::new("↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent"),
                    Rect::new(area.x, area.bottom() - 1, area.width, 1),
                );
            }
            if let Some(band) = band {
                let prompt_id = match band.kind {
                    PromptKind::Question => Id::Question,
                    PromptKind::Approval => Id::Approval,
                    PromptKind::Config => Id::Config,
                };
                let rows = band.rows.min(area.height / 2);
                let at = Rect::new(area.x, area.bottom().saturating_sub(rows), area.width, rows);
                app.view(&prompt_id, frame, at);
            }
        })
    }

    fn refresh_agent_picker(&mut self) {
        let agents = &self.agents;
        self.pickers
            .refresh_agents(|| agents.borrow().picker_items());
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

    /// Carries out what a picker input asked for.
    fn apply_picker_effect(&mut self, effect: PickerEffect) {
        match effect {
            PickerEffect::None => {}
            PickerEffect::ChooseModels(provider) => {
                // Another provider's current model is not in this catalog.
                let current = if self.current_provider() == Some(provider) {
                    self.current_model_name()
                } else {
                    String::new()
                };
                self.pickers.open_models(provider, &current);
            }
            PickerEffect::Preview(preview) => self.write_preview(preview),
            PickerEffect::Close { restore } => {
                if let Some(draft) = restore {
                    self.replace_composer(&draft, CursorPlacement::Start);
                }
                self.finish_close_picker();
            }
            PickerEffect::Insert { text, cursor } => {
                self.finish_close_picker();
                self.replace_composer(&text, CursorPlacement::AfterToken(cursor));
            }
            PickerEffect::RunBuiltin { text, draft } => {
                // The user's own draft stays in the Composer; only the
                // built-in goes to the Agent.
                self.finish_close_picker();
                self.replace_composer(&draft, CursorPlacement::Start);
                self.submit(text, SubmissionSource::Picker);
            }
            PickerEffect::SetModel(model) => self.set_model(model),
            PickerEffect::SetMode(mode) => {
                if self.agent.borrow_mut().dispatch(Command::SetMode(mode)) {
                    self.close_picker();
                }
            }
            PickerEffect::ApplyTheme(name) => {
                self.apply_theme(&name);
                self.close_picker();
            }
            PickerEffect::Inspect(id) => {
                self.close_picker();
                self.agents.borrow_mut().open_inspector(id);
                self.inspector_command(INSPECTOR_CMD_RESET_SCROLL);
            }
            PickerEffect::ToggleAgent(id) => {
                if self.agents.borrow_mut().toggle_hidden(id) {
                    self.refresh_agent_picker();
                }
            }
            PickerEffect::InsertReference(path) => {
                self.insert_file_reference_selection(&path);
                self.close_picker();
            }
            PickerEffect::CredentialMissing(message) => {
                self.write_turn(TurnSummary::Error(message));
                self.finish_close_picker();
            }
        }
    }

    fn write_preview(&mut self, preview: Preview) {
        self.write_composer(&preview.text, CursorPlacement::AfterToken(preview.cursor));
    }

    fn picker_input(&mut self, input: PickerInput) {
        let effect = self.pickers.input(input);
        self.apply_picker_effect(effect);
    }

    /// Opens `kind`. The Provider Picker needs the Agent's entries; `open_provider_picker` opens it.
    fn open_picker(&mut self, kind: PickerKind) {
        if self.is_awaiting_any() {
            return;
        }
        // Keys queued in the same frame behind the one that showed the prompt can still reach
        // the composer; a picker opened by them would sit under a prompt that answers its keys.
        if self.band.prompt_active() {
            return;
        }
        let (draft, provider, model, mode) = (
            self.composer_text(),
            self.current_provider(),
            self.current_model_name(),
            self.current_mode(),
        );
        let effect = {
            let agents = self.agents.borrow();
            self.pickers.open(
                kind,
                OpenSources {
                    agents: &agents,
                    metadata: &self.selection_metadata,
                    provider,
                    model,
                    mode,
                    theme: &self.theme_name,
                    draft,
                },
            )
        };
        self.apply_picker_effect(effect);
    }

    /// Dismisses the picker. A slash picker puts the original draft back.
    fn close_picker(&mut self) {
        self.picker_input(PickerInput::Close);
    }

    /// The Composer's side of a picker closing; the picker itself is already gone.
    fn finish_close_picker(&mut self) {
        self.sync_focus(true);
        if let Some(composer) = self.app.get_component_mut(&Id::Composer) {
            let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_RESET_CURSOR));
        }
    }

    fn picker_select(&mut self) {
        if self.is_awaiting_any() {
            return;
        }
        self.picker_input(PickerInput::Select);
    }

    /// Opens the Provider Picker on the Agent's list of providers.
    fn open_provider_picker(&mut self, entries: Vec<ProviderEntry>) {
        self.pickers.open_providers(entries);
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
        {
            // Selecting the model in force publishes nothing, so no change would clear it, unless
            // an earlier pick is still in flight: that one will publish first, so keep showing
            // this pick until its own snapshot arrives.
            let in_flight = self.pending_model().is_some();
            let pending = (same_provider && (in_flight || !self.is_current_model(&model_id)))
                .then_some(model_id);
            self.set_pending_model(pending);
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
        if self.pickers.is_open() || self.selection_metadata.modes.is_empty() {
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

    /// The mounted Component with this `id`, as its concrete type.
    fn component_mut<C: 'static>(&mut self, id: Id) -> Option<&mut C> {
        self.app
            .get_component_mut(&id)
            .and_then(|component| component.as_any_mut().downcast_mut::<C>())
    }

    fn refresh_themed_components(&mut self) {
        let theme_name = self.current_theme_name().to_string();
        self.band.set_theme(self.theme.clone());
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
        self.theme_name = crate::ui::theme::canonical_name(theme_name).to_string();
        self.refresh_themed_components();
    }

    /// The provider of the snapshot's model; the profile only before the first snapshot.
    fn current_provider(&self) -> Option<ProviderKind> {
        match self.root() {
            Some(session) => Some(session.settings().model.provider()),
            None => ProviderKind::parse(&self.selection_metadata.provider_profile).ok(),
        }
    }

    /// The Model ID picked and sent, shown until the Session carries it.
    fn pending_model(&self) -> Option<ModelId> {
        self.ui.borrow().select(|ui| ui.pending_model.clone())
    }

    fn set_pending_model(&mut self, model: Option<ModelId>) {
        self.ui.borrow_mut().dispatch(UiAction::PendingModel(model));
    }

    fn is_current_model(&self, model: &ModelId) -> bool {
        self.root()
            .is_some_and(|session| &session.settings().model == model)
    }

    /// The mode in force: the Session's once published, the startup mode before that.
    fn current_mode(&self) -> String {
        self.root()
            .map(|session| session.live().mode().to_owned())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| self.selection_metadata.current_mode.clone())
    }

    fn current_model_name(&self) -> String {
        if let Some(model) = self.pending_model() {
            return StartupSelectionMetadata::picker_model_name(&model);
        }

        self.root()
            .map(|session| StartupSelectionMetadata::picker_model_name(&session.settings().model))
            .unwrap_or_else(|| self.selection_metadata.current_model.clone())
    }

    fn current_theme_name(&self) -> &str {
        &self.theme_name
    }

    /// The animation phase of the current frame, read once in `begin_frame`: whole `PHASE_PERIOD`s
    /// of clock time since the model started. The spinner frame, the inspector title pulse and the thinking title all read it, so a frame
    /// that falls in the same period as the last one changes none of them.
    fn phase(&self) -> usize {
        self.ui.borrow().select(phase)
    }

    fn read_phase(&self) -> usize {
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
        let head = self.ui.borrow().select(|ui| ui.prompts.head());
        match self.band.interrupt(head.as_ref()) {
            Interrupt::NotMine => {}
            Interrupt::Handled => return,
            Interrupt::Cancel(command) => {
                self.agent.borrow_mut().dispatch(command);
                return;
            }
            Interrupt::Deny(ids) => {
                for id in ids {
                    self.decide(id, Decision::Deny { note: None });
                }
                return;
            }
        }
        let has_active_work = self.is_awaiting_any()
            || self.root().is_some_and(|session| {
                matches!(
                    SessionTurn::of(&session).summary,
                    TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
                )
            })
            || matches!(
                self.turn_summary(),
                TurnSummary::Streaming | TurnSummary::AwaitingToolResponse
            );
        if has_active_work && !agent_gone(self.agent.borrow().state()) {
            self.agent.borrow_mut().dispatch(Command::Cancel);
            if agent_error(self.agent.borrow().state()).is_some() {
                return;
            }
            self.dispatch_turn(TurnAction::Hold(Some(TurnState::hold_ordinal(
                self.root().as_ref(),
            ))));
            self.write_turn(TurnSummary::Interrupted);
            self.disarm_exit();
        } else if !self.composer_text().is_empty() {
            self.clear_composer();
            self.disarm_exit();
        } else if source == InterruptSource::CtrlC && !self.band.prompt_active() {
            // While a prompt is on screen Ctrl-C belongs to the prompt or the composer
            // (see the early returns above), so the exit confirmation is not armed here.
            let now = self.now();
            if self.ui.borrow().select(|ui| ui.exit.is_armed(now)) {
                self.quit = true;
            } else {
                self.ui.borrow_mut().dispatch(UiAction::Exit(Some(now)));
            }
        }
    }

    fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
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
    /// than a quarter interval after the last Tick's frame finished is merged into that frame: a
    /// backlog then drains at dispatch speed and the keys queued in it are handled promptly,
    /// while a frame that fits in the interval still leaves the next Tick room to draw.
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

    /// Whether a frame Tick draws: the first always does, later ones once a quarter frame
    /// interval has passed since the last Tick's frame.
    fn tick_frame_due(&self) -> bool {
        self.last_tick_frame
            .is_none_or(|last| self.now().saturating_duration_since(last) >= FRAME_INTERVAL / 4)
    }

    fn insert_startup_banner_once(&mut self) {
        if self.startup_banner_inserted {
            return;
        }

        let Some(terminal) = self.terminal.as_mut() else {
            self.startup_banner_inserted = true;
            return;
        };

        let metadata = &self.selection_metadata;
        let lines = banner::lines(
            &metadata.provider_profile,
            &metadata.current_model,
            &metadata.current_working_directory,
            &metadata.current_theme,
            &metadata.skills,
        );
        if let Err(err) = terminal.insert_history(lines) {
            tracing::warn!(error = %err, "failed to insert startup banner into terminal history");
        }

        self.startup_banner_inserted = true;
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        self.agents.borrow_mut().close_inspector();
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
        let Some(session) = self.root() else {
            return;
        };

        let rendered = render_session_lines_with_style_and_tick(
            &session,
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

    /// Draws one frame from the props `prepare_frame` handed over; it changes nothing on the Model, only a component's own state (a clamped scroll).
    fn view(&mut self) -> io::Result<()> {
        let screen = self.screen();
        let inspecting = matches!(screen.base, Base::Inspector(_));
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_inspection(inspecting)?;
        }
        if inspecting {
            return self.view_inspector();
        }
        let prompt_active = screen.prompt.is_some();
        let prompt_id = match screen.prompt.map(|band| band.kind) {
            Some(PromptKind::Question) => Id::Question,
            Some(PromptKind::Config) => Id::Config,
            _ => Id::Approval,
        };
        let prompt_rows_wanted = screen.prompt.map_or(0, |band| band.rows);
        let prompt_rows = prompt_rows_wanted.min(layout::PROMPT_MAX_HEIGHT);
        let shown_picker = self.pickers.shown();
        let modal = shown_picker.as_ref().is_some_and(|shown| shown.modal());
        let picker = shown_picker.as_ref().map(|shown| shown.state());
        let theme = self.theme.clone();
        if self.terminal.is_none() {
            return Ok(());
        }

        let (terminal_width, terminal_height) = self.ui.borrow().select(terminal_size);
        let metrics = self.measure_layout(
            terminal_width,
            terminal_height,
            self.stream.borrow().live_line_count(),
        );
        let permissions_open = screen.base == Base::Permissions;
        // A prompt squeezed below a usable height cannot show what it asks about, so it takes
        // the whole frame and can be read.
        let prompt_fills_frame =
            screen.prompt_fills_frame(metrics.prompt_height, layout::PROMPT_MIN_ROWS);
        let viewport_height = if permissions_open || prompt_fills_frame {
            terminal_height
        } else {
            metrics.viewport_height
        };

        // Field borrows, so the open picker is read in place beside the mutable app and terminal.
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
            let areas = metrics.areas(frame.area());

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

    /// The frame's layout at `width` by `height`: this Model's stores read into plain values for
    /// `layout::measure`.
    fn measure_layout(&self, width: u16, height: u16, stream_line_count: usize) -> Layout {
        let props = checklist_props(&self.agent, &self.ui, &self.theme);
        let todo_rows = self
            .checklist_rows
            .borrow_mut()
            .desired_height(&props, width);
        let picker = self.pickers.shown().map(|shown| shown.footer());
        let inputs = LayoutInputs {
            terminal_height: height,
            composer_lines: self.composer_line_count,
            stream_lines: stream_line_count,
            activity_visible: self.activity_visible(),
            picker,
            todo_rows,
            // The rows `prepare_frame` published for this frame, so the draw does not wrap the prompt again.
            prompt_rows: self.band.published_rows(),
        };
        layout::measure(inputs, |budget| {
            let blocks =
                agent_blocks_props(&self.agent, &self.agents, self.phase(), width, &self.theme);
            self.agent_blocks
                .borrow_mut()
                .desired_height(&blocks, budget)
        })
    }

    fn activity_visible(&self) -> bool {
        self.activity_row_props().visible()
    }
}

mod layout;
mod pickers;
mod prompt_band;
use prompt_band::{Band, BandChange, Interrupt, Shown};
mod reported_failures;
mod restorations;
#[cfg(test)]
mod tests;
