use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::app;
#[cfg(test)]
use super::layout::Layout;
use super::steps;
use crate::agent::protocol::QuestionId;
use crate::agent::types::Session;
use crate::identity::Same;
use crate::ui::realm::components::activity::{ActivityRow, activity_props};
use crate::ui::realm::components::agent_blocks::AgentBlocks;
use crate::ui::realm::components::config_prompt::{ConfigMount, ConfigPrompt};
use crate::ui::realm::components::inspector::AgentInspector;
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::permission_prompt::{ApprovalMount, PermissionPrompt};
use crate::ui::realm::components::permissions::PermissionsPanel;
use crate::ui::realm::components::picker::{ModalStartup, Picker};
use crate::ui::realm::components::prompt::{Clock, system_clock};
use crate::ui::realm::components::question_prompt::{QuestionMount, QuestionPrompt};
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::components::todos::Checklist;
use crate::ui::realm::components::{Composer, GlobalEvents};
use crate::ui::realm::git_probe::{self, GitProbeFn, ProbeSchedule};
use crate::ui::realm::interrupt::Interrupter;
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{Id, RealmApp, UiMsg};
use crate::ui::store::agent::AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
use crate::ui::store::screen::{Base, Keys, PromptKind, Screen};
use crate::ui::store::turn::TurnSummary;
use crate::ui::store::turn::{SessionTurnMemo, ShownTurn, TurnAction, shown_turn};
use crate::ui::store::ui::{ActiveTheme, UiAction, quit, terminal_size};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::theme::{UiTheme, name_for};
use crate::ui::views::banner;
use crate::ui::views::footer::GitSnapshot;
use crate::ui::views::{ActivityProps, PermissionsSources};
use tuirealm::application::{Application, ApplicationResult, PollStrategy};
use tuirealm::event::NoUserEvent;
use tuirealm::listener::EventListenerCfg;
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
    /// The approval, question and Config prompts, shared with their mounted components so the
    /// layout can ask each for its rows.
    permission_prompt: Shared<PermissionPrompt>,
    question_prompt: Shared<QuestionPrompt>,
    config_prompt: Shared<ConfigPrompt>,
    /// What the steps remember between frames: the prompt on screen and the failures reported.
    cursors: steps::Cursors,
    /// The draft, its cursor and Composer History; the Composer edits it and the Model writes it
    /// for the pickers and restorations.
    composer_store: Shared<ComposerStore>,
    /// What the Session says about the turn, scanned once per root and shared with the Activity
    /// Row. The turn summary itself is derived (`store::turn`); its history lives in the UI Store.
    session_turn: Shared<SessionTurnMemo>,
    /// When the animation phase counts from; see `Model::phase`.
    animation_start: Instant,
    git_probe: Option<GitProbeFn>,
    git_schedule: ProbeSchedule,
    clock: Clock,
    /// When the last frame Tick finished drawing, so Ticks that stacked up behind a slow frame
    /// are merged into it instead of each drawing again.
    last_tick_frame: Option<Instant>,
    /// Set by the process when a signal ends the run; the UI then quits whatever is unsent.
    external_quit: Option<Arc<std::sync::atomic::AtomicBool>>,
    selection_metadata: StartupSelectionMetadata,
    background_tx: tokio::sync::mpsc::UnboundedSender<UiMsg>,
    background_rx: tokio::sync::mpsc::UnboundedReceiver<UiMsg>,
    startup_banner_inserted: bool,
}

/// What differs between the runtime Model and a test Model.
struct ModelParts {
    listener_cfg: EventListenerCfg<NoUserEvent>,
    #[cfg(test)]
    publisher: Option<crate::ui::store::test_support::LiveFixture>,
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
        if let Some(picker) = self.component_mut::<Picker>(Id::Picker) {
            picker.set_agent_catalog(catalog);
        }
    }

    fn new(opts: ModelOpts<T>) -> io::Result<Self> {
        let parts = ModelParts {
            listener_cfg: Self::event_listener_config(),
            #[cfg(test)]
            publisher: None,
            git_probe: Some(Arc::new(git_probe::probe) as GitProbeFn),
            spawn_file_reference_search: true,
        };
        Self::build(opts, parts).map_err(|err| io::Error::other(err.to_string()))
    }

    /// The one place a Model is put together; `new` and `new_test` differ only in `parts`.
    fn build(opts: ModelOpts<T>, parts: ModelParts) -> ApplicationResult<Self> {
        let configured = &opts.selection_metadata.current_theme;
        let theme_name = name_for(&opts.theme, configured);
        let (background_tx, background_rx) = tokio::sync::mpsc::unbounded_channel();
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut()
            .dispatch(UiAction::Theme(Box::new(ActiveTheme {
                name: theme_name,
                theme: opts.theme.clone(),
            })));
        let agent = Shared::new(opts.agent);
        let composer_store =
            Shared::new(ComposerStore::new(opts.selection_metadata.skills.clone()));
        let session_turn = Shared::default();
        let composer = Composer::new(
            agent.clone(),
            ui.clone(),
            composer_store.clone(),
            session_turn.clone(),
        )
        .with_clock(opts.clock.clone())
        .with_modes(
            opts.selection_metadata.modes.clone(),
            opts.selection_metadata.current_mode.clone(),
        );
        let config_prompt = ConfigPrompt::new(
            agent.clone(),
            ui.clone(),
            opts.selection_metadata.modes.clone(),
            opts.theme.clone(),
            opts.clock.clone(),
        );
        let interrupter = Interrupter::new(
            agent.clone(),
            ui.clone(),
            composer_store.clone(),
            session_turn.clone(),
            opts.clock.clone(),
        );
        let permission_prompt = PermissionPrompt::new(
            agent.clone(),
            ui.clone(),
            opts.clock.clone(),
            interrupter.clone(),
        );
        let question_prompt =
            QuestionPrompt::new(agent.clone(), ui.clone(), opts.clock.clone(), interrupter);
        let mut model = Self {
            app: Self::app_with_composer(composer, parts.listener_cfg)?,
            terminal: opts.terminal,
            agent,
            ui,
            #[cfg(test)]
            publisher: parts.publisher,
            observed: None,
            permission_prompt: Shared::new(permission_prompt),
            question_prompt: Shared::new(question_prompt),
            config_prompt: Shared::new(config_prompt),
            cursors: steps::Cursors::default(),
            composer_store,
            session_turn,
            animation_start: (opts.clock)(),
            git_probe: parts.git_probe,
            git_schedule: ProbeSchedule::Idle,
            clock: opts.clock.clone(),
            last_tick_frame: None,
            external_quit: None,
            selection_metadata: opts.selection_metadata,
            background_tx,
            background_rx,
            startup_banner_inserted: false,
        };
        model.mount_checklist()?;
        model.mount_inspector()?;
        model.mount_footer(parts.spawn_file_reference_search)?;
        model.mount_prompts()?;
        model.read_terminal_size();
        Ok(model)
    }

    /// Mounts the Checklist, which holds handles to the stores it selects from.
    fn mount_checklist(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Checklist,
            Box::new(Checklist::new(self.agent.clone(), self.ui.clone())),
            Vec::new(),
        )
    }

    /// Mounts the Agent Inspector, which selects its props from the stores in its draw.
    fn mount_inspector(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::AgentInspector,
            Box::new(AgentInspector::new(self.agent.clone(), self.ui.clone())),
            Vec::new(),
        )
    }

    /// Mounts the Activity Row, Status Bar, Mode Line and Picker, which hold handles to the
    /// stores they select from.
    fn mount_footer(&mut self, spawn_file_search: bool) -> ApplicationResult<()> {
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
            Box::new(Stream::new(self.ui.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::AgentBlocks,
            Box::new(AgentBlocks::new(self.agent.clone(), self.ui.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::StatusBar,
            Box::new(StatusBar::new(
                self.agent.clone(),
                self.ui.clone(),
                self.selection_metadata.current_model.clone(),
            )),
            Vec::new(),
        )?;
        self.app.mount(
            Id::ModeLine,
            Box::new(ModeLine::new(
                self.agent.clone(),
                self.ui.clone(),
                self.composer_store.clone(),
                self.selection_metadata.current_mode.clone(),
                self.clock.clone(),
            )),
            Vec::new(),
        )?;
        // The Picker is handed every event, so it sees an open request or a key the Composer
        // forwarded as soon as the event that caused it is handled.
        self.app.mount(
            Id::Picker,
            Box::new(
                Picker::new(
                    self.agent.clone(),
                    self.ui.clone(),
                    self.composer_store.clone(),
                    self.session_turn.clone(),
                    self.selection_metadata.skills.clone(),
                    ModalStartup::from(&self.selection_metadata),
                )
                .with_file_search(
                    PathBuf::from(&self.selection_metadata.current_working_directory),
                    Duration::from_millis(self.selection_metadata.file_reference_git_timeout_ms),
                    spawn_file_search,
                ),
            ),
            vec![Sub::new(EventClause::Any, SubClause::Always)],
        )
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
        )?;
        self.app.mount(
            Id::Config,
            Box::new(ConfigMount(self.config_prompt.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::Permissions,
            Box::new(PermissionsPanel::new(
                self.agent.clone(),
                self.permissions_sources(),
                self.ui.clone(),
            )),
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
        steps::write_turn(&self.agent, &self.ui, summary);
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

    fn quit(&self) -> bool {
        self.ui.borrow().select(quit)
    }

    fn request_quit(&mut self) {
        self.ui.borrow_mut().dispatch(UiAction::Quit(true));
    }

    /// The Activity Row's props as the Row selects them.
    fn activity_row_props(&self) -> ActivityProps {
        activity_props(&self.agent, &self.ui, &self.session_turn)
    }

    /// The root Session the Agent Store pinned this frame; none before the first frame.
    fn root(&self) -> Option<Session> {
        self.agent.borrow().root().cloned()
    }

    /// The draft the user is writing.
    fn composer_text(&self) -> String {
        self.composer_store.borrow().draft().to_string()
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
        self.agent.borrow_mut().abandon_awaiting();
        steps::flush_restorations(&self.agent, &self.composer_store);
        // Unlocks the shown question: a reply sent but never answered would stay locked.
        if let Some(id) = self.shown_question_id() {
            let error = AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
            self.agent.borrow_mut().fail_question(id, error);
        }
        if (self.composer_text().is_empty()
            || crate::command::registry::is_quit(&self.composer_text()))
            && steps::waiting_prompt_kind(&self.agent) != Some(PromptKind::Question)
        {
            self.request_quit();
        } else if !matches!(self.turn_summary(), TurnSummary::Error(_)) {
            self.write_turn(TurnSummary::Error(
                AGENT_COMMAND_CHANNEL_CLOSED_ERROR.into(),
            ));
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
        let refocus = steps::apply(
            previous.as_ref(),
            &session,
            &self.agent,
            &self.ui,
            &self.composer_store,
            &mut self.cursors,
        );
        if refocus {
            self.sync_focus(true);
        }
    }

    /// The post-observe phase: prepares everything `view()` reads. Each frame runs it after
    /// `begin_frame` and before the draw. While an Agent Inspector is open the
    /// root transcript is left alone.
    fn prepare_frame(&mut self) {
        if matches!(self.screen().base, Base::Inspector(_)) {
            return;
        }
        self.commit_transcript();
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
        let terminal = self.terminal.as_mut();
        self.ui
            .borrow_mut()
            .commit(session, |lines| match terminal {
                Some(terminal) => terminal.insert_history(lines),
                None => Ok(()),
            });
    }

    /// Handles one message, then re-derives who has the keys, so the next event is routed to
    /// whoever has them now.
    fn update(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::Tick => {}
            UiMsg::GitProbeFinished(snapshot) => self.git_probe_finished(snapshot),
        }
        // A summary the event wrote (Ctrl-C) ends work now, whatever the next publish says.
        self.probe_when_work_ends();
        self.sync_focus(false);
    }

    /// The Screen for the published Session and the state the Model owns.
    fn screen(&self) -> Screen {
        self.ui
            .borrow()
            .select(|ui| crate::ui::store::screen::current(&self.agent.borrow(), ui))
    }

    /// The question on screen.
    fn shown_question_id(&self) -> Option<QuestionId> {
        steps::shown_question_id(&self.agent)
    }

    /// Runs the shown-prompt step, derives who has the keys and gives them the keyboard if they
    /// do not have it already. The one place the keyboard moves. `reassert` gives it again even then.
    fn sync_focus(&mut self, reassert: bool) {
        let reassert = steps::shown_prompt(&mut self.cursors, &self.agent, &self.ui) || reassert;
        let target = match self.screen().keys {
            Keys::Prompt(PromptKind::Question) => Id::Question,
            Keys::Prompt(PromptKind::Approval) => Id::Approval,
            Keys::Prompt(PromptKind::Config) => Id::Config,
            Keys::Picker => Id::Picker,
            Keys::Permissions => Id::Permissions,
            Keys::Inspector => Id::AgentInspector,
            Keys::Composer => Id::Composer,
        };
        if reassert || self.app.focus() != Some(&target) {
            let _ = self.app.active(&target);
        }
    }

    /// The startup Default and Config rules and paths, formatted once when the panel is mounted so the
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

    /// The mounted Component with this `id`, as its concrete type.
    fn component_mut<C: 'static>(&mut self, id: Id) -> Option<&mut C> {
        self.app
            .get_component_mut(&id)
            .and_then(|component| component.as_any_mut().downcast_mut::<C>())
    }

    #[cfg(test)]
    fn theme(&self) -> UiTheme {
        self.ui.borrow().select(crate::ui::store::ui::theme)
    }

    /// The animation phase of the current frame, read once in `begin_frame`: whole `PHASE_PERIOD`s
    /// of clock time since the model started. The spinner frame, the inspector title pulse and the thinking title all read it, so a frame
    /// that falls in the same period as the last one changes none of them.
    #[cfg(test)]
    fn phase(&self) -> usize {
        self.ui.borrow().select(crate::ui::store::ui::phase)
    }

    fn read_phase(&self) -> usize {
        let elapsed = self.now().saturating_duration_since(self.animation_start);
        (elapsed.as_millis() / PHASE_PERIOD.as_millis()) as usize
    }

    fn process_realm_messages(&mut self, messages: Vec<UiMsg>) {
        for msg in messages {
            self.update(msg);
        }
        // A key may have written a summary (Ctrl-C) without sending a message.
        self.probe_when_work_ends();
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

        while !self.quit() {
            if self
                .external_quit
                .as_ref()
                .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
            {
                self.request_quit();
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
        self.sync_focus(false); // a no-message event may still have moved the Screen
        if frame {
            self.draw_frame()?;
            // Read after the draw, so the Ticks that queued while it ran are merged into it.
            self.last_tick_frame = Some(self.now());
        }
        Ok(())
    }

    /// Whether a frame Tick draws: the first always, later ones a quarter interval after the last.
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
        self.ui.borrow_mut().dispatch(UiAction::Inspect(None));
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

        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        self.ui
            .borrow_mut()
            .flush_stable(&session, |lines| terminal.insert_history(lines));
    }

    /// Draws one frame from the props `prepare_frame` handed over; it changes nothing on the Model, only a component's own state (a clamped scroll).
    fn view(&mut self) -> io::Result<()> {
        let screen = self.screen();
        let size = self.ui.borrow().select(terminal_size);
        let activity_visible = self.activity_visible();
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(());
        };
        app::view(&mut self.app, terminal, &screen, size, activity_visible)
    }

    /// The terminal's width as of the latest `Resized`.
    #[cfg(test)]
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

    /// The frame's layout at `width` by `height` for `stream_line_count` live lines.
    #[cfg(test)]
    fn measure_layout(&mut self, width: u16, height: u16, stream_line_count: usize) -> Layout {
        let prompt = self.screen().prompt;
        let activity_visible = self.activity_visible();
        app::measure_with_stream(
            &mut self.app,
            prompt,
            (width, height),
            activity_visible,
            stream_line_count,
        )
        .layout
    }

    /// The frame's layout at `width` by `height`, as the App view measures it.
    #[cfg(test)]
    fn layout_at(&mut self, width: u16, height: u16) -> Layout {
        let prompt = self.screen().prompt;
        let activity_visible = self.activity_visible();
        app::measure(&mut self.app, prompt, (width, height), activity_visible).layout
    }

    /// Rows the shown prompt wants at `width`.
    #[cfg(test)]
    fn prompt_rows(&mut self, width: u16) -> Option<u16> {
        let prompt = self.screen().prompt;
        app::prompt_rows(&mut self.app, prompt, width)
    }

    fn activity_visible(&self) -> bool {
        self.activity_row_props().visible()
    }
}

#[cfg(test)]
mod tests;
