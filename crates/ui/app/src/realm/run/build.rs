//! Putting a Runtime together: its options, the stores and components it mounts, and the
//! listener configuration the live loop uses.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::{FRAME_INTERVAL, Runtime};
use crate::realm::clipboard::{ClipboardWorker, Native, Route};
use crate::realm::editor::{ExternalEditor, ShellEditor};
use crate::realm::frame_clock::{FrameBusy, FrameClock, Gated, InputGate, TerminalInput};
use crate::realm::git_probe::ProbeSchedule;
use crate::realm::terminal::{MisoTerminal, RealmTerminal};
use miso_core::config::ThemeName;
use miso_ui_components::PermissionsSources;
use miso_ui_store::ui::UiAction;
use miso_ui_store::{AgentStore, ComposerStore, Shared, UiStore};
use miso_ui_views::ActivityRow;
use miso_ui_views::AgentRows;
use miso_ui_views::Checklist;
use miso_ui_views::ConfigPrompt;
use miso_ui_views::FooterSelection;
use miso_ui_views::Interrupter;
use miso_ui_views::McpStatusRows;
use miso_ui_views::ModeLine;
use miso_ui_views::PermissionPrompt;
use miso_ui_views::PermissionsPanel;
use miso_ui_views::Picker;
use miso_ui_views::ProjectServersPrompt;
use miso_ui_views::StartupSelectionMetadata;
use miso_ui_views::StatusBar;
use miso_ui_views::Transcript;
use miso_ui_views::UpdatePrompt;
use miso_ui_views::WhichKey;
use miso_ui_views::{Clock, WallClock, system_clock, system_wall_clock};
use miso_ui_views::{Composer, GlobalEvents};
use miso_ui_views::{Id, RealmApp};
use miso_ui_views::{PlanReviewView, QuestionPrompt};
use miso_ui_views::{TrustPrompt, asks_at_startup, trust_standing};
use tuirealm::application::{Application, ApplicationResult};
use tuirealm::event::NoUserEvent;
use tuirealm::listener::EventListenerCfg;
use tuirealm::subscription::{EventClause, Sub, SubClause};

/// What differs between the live Runtime and a test Runtime.
pub(super) struct RuntimeParts {
    pub(super) listener_cfg: EventListenerCfg<NoUserEvent>,
    /// The short name of the user's editor, which the Plan Review shows.
    pub(super) editor_name: String,
    #[cfg(test)]
    pub(super) publisher: Option<miso_ui_store::test_support::LiveFixture>,
}

pub(super) struct RuntimeOpts<T = RealmTerminal> {
    pub(super) agent: AgentStore,
    pub(super) terminal: Option<T>,
    pub(super) theme: ThemeName,
    pub(super) selection_metadata: StartupSelectionMetadata,
    /// The time source of the Runtime and its prompts; tests move it by hand.
    pub(super) clock: Clock,
    /// The wall clock the Activity Row measures elapsed time on; tests fix it.
    pub(super) wall_clock: WallClock,
    /// Shared by the Runtime, which marks it, and the frame clock, which takes it.
    pub(super) frame_busy: FrameBusy,
}

impl RuntimeOpts<RealmTerminal> {
    fn runtime(
        agent: AgentStore,
        theme: ThemeName,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            agent,
            terminal: Some(RealmTerminal::new()?),
            theme,
            selection_metadata,
            clock: system_clock(),
            wall_clock: system_wall_clock(),
            frame_busy: FrameBusy::default(),
        })
    }
}

/// Terminal input and the frame Tick, both from the one frame clock. Nothing else wakes the UI:
/// the Agent's Session, what the Daemon sent and its closing are read at the start of each frame.
fn event_listener_config(frame_busy: FrameBusy, gate: InputGate) -> EventListenerCfg<NoUserEvent> {
    let input = Gated::new(TerminalInput, gate);
    let clock = FrameClock::new(input, FRAME_INTERVAL, frame_busy);
    // The clock's own wait paces the worker, so it is polled again at once, for one event.
    EventListenerCfg::default().add_port(Box::new(clock), Duration::ZERO, 1)
}

impl Runtime<RealmTerminal> {
    pub(crate) fn new_with_io(
        agent: AgentStore,
        theme: ThemeName,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        // Resolved once, from the environment Miso started in.
        let editor = ShellEditor::resolve(|name| std::env::var_os(name));
        let opts = RuntimeOpts::runtime(agent, theme, selection_metadata)?;
        let runtime = Self::new(opts, editor)?;
        // Only here, so no other Runtime can reach the machine's clipboard or its tmux.
        let route = Route::parse(|name| std::env::var_os(name));
        *runtime.clipboard.borrow_mut() =
            Some(Box::new(ClipboardWorker::new(route, Native::default())));
        Ok(runtime)
    }
}

impl<T: MisoTerminal> Runtime<T> {
    pub(super) fn new(opts: RuntimeOpts<T>, editor: ShellEditor) -> io::Result<Self> {
        let gate = InputGate::default();
        let listener = {
            let (frame_busy, gate) = (opts.frame_busy.clone(), gate.clone());
            move || event_listener_config(frame_busy.clone(), gate.clone())
        };
        let parts = RuntimeParts {
            listener_cfg: listener(),
            editor_name: editor.name(),
            #[cfg(test)]
            publisher: None,
        };
        let mut runtime =
            Self::build(opts, parts).map_err(|err| io::Error::other(err.to_string()))?;
        runtime.editor = Some(ExternalEditor::new(editor, gate, listener));
        Ok(runtime)
    }

    /// The one place a Runtime is put together; `new` and `new_test` differ only in `parts`.
    pub(super) fn build(opts: RuntimeOpts<T>, parts: RuntimeParts) -> ApplicationResult<Self> {
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut()
            .dispatch(UiAction::Verbosity(opts.selection_metadata.verbosity));
        ui.borrow_mut().dispatch(UiAction::Theme(opts.theme));
        ui.borrow_mut()
            .dispatch(UiAction::Cursor(opts.selection_metadata.cursor));
        ui.borrow_mut().dispatch(UiAction::SpinnerVerbs(
            opts.selection_metadata.spinner_verbs.clone(),
        ));
        ui.borrow_mut()
            .dispatch(UiAction::Keymap(opts.selection_metadata.keymap.clone()));
        ui.borrow_mut().dispatch(UiAction::ProviderModels {
            provider_table: opts.selection_metadata.provider_table.clone(),
            model_names: opts.selection_metadata.model_names.clone(),
        });
        let agent = Shared::new(opts.agent);
        let composer_store =
            Shared::new(ComposerStore::new(opts.selection_metadata.skills.clone()));
        let session_turn = Shared::default();
        let interrupter = Interrupter::new(
            agent.clone(),
            ui.clone(),
            composer_store.clone(),
            session_turn.clone(),
            opts.clock.clone(),
        );
        let composer = Composer::new(
            agent.clone(),
            ui.clone(),
            composer_store.clone(),
            session_turn.clone(),
            interrupter.clone(),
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
            (
                opts.selection_metadata.workspace_root.clone(),
                opts.selection_metadata.home.clone(),
            ),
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
        let trust_prompt = TrustPrompt::new(
            agent.clone(),
            ui.clone(),
            opts.selection_metadata.workspace_root.clone(),
            opts.selection_metadata.home.clone(),
            &opts.selection_metadata.sandbox,
            opts.clock.clone(),
        );
        let project_servers_prompt = ProjectServersPrompt::new(
            agent.clone(),
            ui.clone(),
            opts.selection_metadata.workspace_root.clone(),
            opts.selection_metadata.home.clone(),
            opts.clock.clone(),
        );
        let update_prompt = UpdatePrompt::new(agent.clone(), ui.clone(), opts.clock.clone());
        let mut app = Self::app_with_composer(composer, parts.listener_cfg)?;
        // The approval, question, Config and Trust prompts: each is the prompt on screen while it is
        // shown, drawing itself, taking its keys and answering the layout's `Measure`.
        app.mount(Id::Approval, Box::new(permission_prompt), Vec::new())?;
        app.mount(
            Id::PlanReview,
            Box::new(PlanReviewView::new(
                agent.clone(),
                ui.clone(),
                opts.clock.clone(),
                parts.editor_name,
            )),
            Vec::new(),
        )?;
        app.mount(Id::Question, Box::new(question_prompt), Vec::new())?;
        app.mount(Id::Config, Box::new(config_prompt), Vec::new())?;
        app.mount(Id::Trust, Box::new(trust_prompt), Vec::new())?;
        app.mount(
            Id::ProjectServers,
            Box::new(project_servers_prompt),
            Vec::new(),
        )?;
        app.mount(Id::Update, Box::new(update_prompt), Vec::new())?;
        // A folder nobody has decided on is asked about before the first turn.
        let metadata = &opts.selection_metadata;
        let standing = trust_standing(
            &agent.borrow(),
            &metadata.workspace_root,
            metadata.home.as_deref(),
        );
        if asks_at_startup(&standing, &metadata.sandbox) {
            ui.borrow_mut().dispatch(UiAction::OpenTrust);
        }
        let mut runtime = Self {
            app,
            terminal: opts.terminal,
            agent,
            ui,
            #[cfg(test)]
            publisher: parts.publisher,
            observed: None,
            reported: None,
            composer_store,
            session_turn,
            animation_start: (opts.clock)(),
            git_schedule: ProbeSchedule::Idle,
            clipboard: Default::default(),
            clock: opts.clock.clone(),
            wall_clock: opts.wall_clock.clone(),
            last_tick_frame: None,
            frame_busy: opts.frame_busy,
            external_quit: None,
            relauncher: None,
            editor: None,
            selection_metadata: opts.selection_metadata,
            startup_banner_inserted: false,
        };
        runtime.mount_checklist()?;
        runtime.mount_transcript()?;
        runtime.mount_footer()?;
        runtime.mount_permissions()?;
        runtime.app.mount(
            Id::UsageContext,
            Box::new(miso_ui_views::UsageContext::new(
                runtime.agent.clone(),
                runtime.ui.clone(),
            )),
            Vec::new(),
        )?;
        runtime.read_terminal_size();
        Ok(runtime)
    }

    /// Mounts the Checklist, which holds handles to the stores it selects from.
    fn mount_checklist(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Checklist,
            Box::new(Checklist::new(self.agent.clone(), self.ui.clone())),
            Vec::new(),
        )
    }

    /// Mounts the Transcript, which selects its props from the stores in its draw. The Composer
    /// has the keys, so the Transcript is handed every event: the keys that scroll or follow it
    /// (PgUp, PgDn and Enter), any other key or paste, which ends a press, the mouse and the
    /// Tick.
    fn mount_transcript(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::Transcript,
            Box::new(
                Transcript::new(self.agent.clone(), self.ui.clone())
                    .with_clipboard(self.clipboard.clone())
                    .with_clock(self.clock.clone()),
            ),
            vec![Sub::new(EventClause::Any, SubClause::Always)],
        )
    }

    /// Mounts the Activity Row, Status Bar, Mode Line and Picker, which hold handles to the
    /// stores they select from.
    fn mount_footer(&mut self) -> ApplicationResult<()> {
        self.app.mount(
            Id::FooterSelection,
            Box::new(FooterSelection::new(
                self.agent.clone(),
                self.ui.clone(),
                self.clipboard.clone(),
            )),
            vec![Sub::new(EventClause::Any, SubClause::Always)],
        )?;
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
            Id::McpStatusRows,
            Box::new(McpStatusRows::new(self.agent.clone(), self.ui.clone())),
            Vec::new(),
        )?;
        self.app.mount(
            Id::AgentRows,
            Box::new(AgentRows::new(
                self.agent.clone(),
                self.ui.clone(),
                self.session_turn.clone(),
            )),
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
            Id::WhichKey,
            Box::new(WhichKey::new(self.ui.clone())),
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
            Box::new(Picker::new(
                self.agent.clone(),
                self.ui.clone(),
                self.composer_store.clone(),
                self.session_turn.clone(),
                self.selection_metadata.skills.clone(),
                self.selection_metadata.clone(),
            )),
            vec![Sub::new(EventClause::Any, SubClause::Always)],
        )
    }

    /// Mounts the permissions panel, which selects from the Agent Store and the UI Store.
    fn mount_permissions(&mut self) -> ApplicationResult<()> {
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

    pub(super) fn app_with_composer(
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

    /// The startup Default and Config rules and paths, formatted once when the panel is mounted so the
    /// per-frame selector only clones `Arc`s.
    pub(super) fn permissions_sources(&self) -> Arc<PermissionsSources> {
        let overview = &self.selection_metadata.permissions;
        Arc::new(PermissionsSources {
            defaults: overview.defaults.clone(),
            config: overview.config.clone(),
            config_mcp: overview.config_mcp.clone(),
            config_path: overview.config_path.display().to_string(),
            read_roots: overview
                .read_roots
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
        })
    }
}
