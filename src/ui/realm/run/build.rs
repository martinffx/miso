//! Putting a Runtime together: its options, the stores and components it mounts, and the
//! listener configuration the live loop uses.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use super::startup::StartupSelectionMetadata;
use super::{FRAME_INTERVAL, Runtime};
use crate::ui::realm::components::activity::ActivityRow;
use crate::ui::realm::components::agent_rows::AgentRows;
use crate::ui::realm::components::config_prompt::ConfigPrompt;
use crate::ui::realm::components::mcp_status::McpStatusRows;
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::permission_prompt::PermissionPrompt;
use crate::ui::realm::components::permissions::PermissionsPanel;
use crate::ui::realm::components::picker::Picker;
use crate::ui::realm::components::project_servers_prompt::ProjectServersPrompt;
use crate::ui::realm::components::prompt::{Clock, WallClock, system_clock, system_wall_clock};
use crate::ui::realm::components::question_prompt::QuestionPrompt;
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::components::todos::Checklist;
use crate::ui::realm::components::transcript::Transcript;
use crate::ui::realm::components::trust_prompt::{self, TrustPrompt};
use crate::ui::realm::components::which_key::WhichKey;
use crate::ui::realm::components::{Composer, GlobalEvents};
use crate::ui::realm::git_probe::ProbeSchedule;
use crate::ui::realm::interrupt::Interrupter;
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{Id, RealmApp};
use crate::ui::store::ui::{ActiveTheme, UiAction};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::theme::{UiTheme, name_for};
use crate::ui::views::PermissionsSources;
use tuirealm::application::{Application, ApplicationResult};
use tuirealm::event::{Key, KeyEvent, KeyModifiers, MouseEventKind, NoUserEvent};
use tuirealm::listener::EventListenerCfg;
use tuirealm::subscription::{EventClause, MouseEventClause, Sub, SubClause};

/// What differs between the live Runtime and a test Runtime.
pub(super) struct RuntimeParts {
    pub(super) listener_cfg: EventListenerCfg<NoUserEvent>,
    #[cfg(test)]
    pub(super) publisher: Option<crate::ui::store::test_support::LiveFixture>,
}

pub(super) struct RuntimeOpts<T = RealmTerminal> {
    pub(super) agent: AgentStore,
    pub(super) terminal: Option<T>,
    pub(super) theme: UiTheme,
    pub(super) selection_metadata: StartupSelectionMetadata,
    /// The time source of the Runtime and its prompts; tests move it by hand.
    pub(super) clock: Clock,
    /// The wall clock the Activity Row measures elapsed time on; tests fix it.
    pub(super) wall_clock: WallClock,
}

impl RuntimeOpts<RealmTerminal> {
    fn runtime(
        agent: AgentStore,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Ok(Self {
            agent,
            terminal: Some(RealmTerminal::new(selection_metadata.display_mode)?),
            theme,
            selection_metadata,
            clock: system_clock(),
            wall_clock: system_wall_clock(),
        })
    }
}

impl Runtime<RealmTerminal> {
    pub fn new_with_io(
        agent: AgentStore,
        theme: UiTheme,
        selection_metadata: StartupSelectionMetadata,
    ) -> io::Result<Self> {
        Self::new(RuntimeOpts::runtime(agent, theme, selection_metadata)?)
    }
}

impl<T: MisoTerminal> Runtime<T> {
    pub(super) fn new(opts: RuntimeOpts<T>) -> io::Result<Self> {
        let parts = RuntimeParts {
            listener_cfg: Self::event_listener_config(),
            #[cfg(test)]
            publisher: None,
        };
        Self::build(opts, parts).map_err(|err| io::Error::other(err.to_string()))
    }

    /// The one place a Runtime is put together; `new` and `new_test` differ only in `parts`.
    pub(super) fn build(opts: RuntimeOpts<T>, parts: RuntimeParts) -> ApplicationResult<Self> {
        let configured = &opts.selection_metadata.current_theme;
        let theme_name = name_for(&opts.theme, configured);
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut()
            .dispatch(UiAction::DisplayMode(opts.selection_metadata.display_mode));
        ui.borrow_mut()
            .dispatch(UiAction::Theme(Box::new(ActiveTheme {
                name: theme_name,
                theme: opts.theme.clone(),
            })));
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
        let mut app = Self::app_with_composer(composer, parts.listener_cfg)?;
        // The approval, question, Config and Trust prompts: each is the prompt on screen while it is
        // shown, drawing itself, taking its keys and answering the layout's `Measure`.
        app.mount(Id::Approval, Box::new(permission_prompt), Vec::new())?;
        app.mount(Id::Question, Box::new(question_prompt), Vec::new())?;
        app.mount(Id::Config, Box::new(config_prompt), Vec::new())?;
        app.mount(Id::Trust, Box::new(trust_prompt), Vec::new())?;
        app.mount(
            Id::ProjectServers,
            Box::new(project_servers_prompt),
            Vec::new(),
        )?;
        // A folder nobody has decided on is asked about before the first turn.
        let metadata = &opts.selection_metadata;
        let standing = trust_prompt::standing(
            &agent.borrow(),
            &metadata.workspace_root,
            metadata.home.as_deref(),
        );
        if trust_prompt::asks_at_startup(&standing, &metadata.sandbox) {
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
            clock: opts.clock.clone(),
            wall_clock: opts.wall_clock.clone(),
            last_tick_frame: None,
            external_quit: None,
            selection_metadata: opts.selection_metadata,
            startup_banner_inserted: false,
        };
        runtime.mount_checklist()?;
        runtime.mount_transcript()?;
        runtime.mount_footer()?;
        runtime.mount_permissions()?;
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
    /// has the keys in a Subagent's view, so the Transcript is handed the keys that scroll it or
    /// follow it (PgUp, PgDn and Enter), the mouse, and the Tick.
    fn mount_transcript(&mut self) -> ApplicationResult<()> {
        let keys = [Key::PageUp, Key::PageDown, Key::Enter]
            .map(|key| EventClause::Keyboard(KeyEvent::from(key)));
        // tuirealm matches a mouse clause by its ranges alone, so this one takes every kind and
        // modifier; a second clause would hand each event over twice.
        let mouse = EventClause::Mouse(MouseEventClause {
            kind: MouseEventKind::Down(tuirealm::event::MouseButton::Left),
            modifiers: KeyModifiers::NONE,
            column: 0..u16::MAX,
            row: 0..u16::MAX,
        });
        let subscriptions = keys
            .into_iter()
            .chain([mouse, EventClause::Tick])
            .map(|event| Sub::new(event, SubClause::Always))
            .collect();
        self.app.mount(
            Id::Transcript,
            Box::new(Transcript::new(self.agent.clone(), self.ui.clone())),
            subscriptions,
        )
    }

    /// Mounts the Activity Row, Status Bar, Mode Line and Picker, which hold handles to the
    /// stores they select from.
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
            Box::new(Stream::new(self.ui.clone())),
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

    /// Terminal input and the frame Tick. Nothing else wakes the UI: the Agent's Session, what the
    /// Daemon sent and its closing are read at the start of each frame.
    fn event_listener_config() -> EventListenerCfg<NoUserEvent> {
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(FRAME_INTERVAL)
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
