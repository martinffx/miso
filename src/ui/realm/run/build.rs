//! Putting a Runtime together: its options, the stores and components it mounts, and the
//! listener configuration the live loop uses.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::startup::StartupSelectionMetadata;
use super::{FRAME_INTERVAL, Runtime};
use crate::ui::realm::components::activity::ActivityRow;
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
use crate::ui::realm::steps;
use crate::ui::realm::terminal::{MisoTerminal, RealmTerminal};
use crate::ui::realm::types::{Id, RealmApp};
use crate::ui::store::ui::{ActiveTheme, UiAction};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use crate::ui::theme::{UiTheme, name_for};
use crate::ui::views::PermissionsSources;
use tuirealm::application::{Application, ApplicationResult};
use tuirealm::event::NoUserEvent;
use tuirealm::listener::EventListenerCfg;
use tuirealm::subscription::{EventClause, Sub, SubClause};

/// What differs between the live Runtime and a test Runtime.
pub(super) struct RuntimeParts {
    pub(super) listener_cfg: EventListenerCfg<NoUserEvent>,
    #[cfg(test)]
    pub(super) publisher: Option<crate::ui::store::test_support::LiveFixture>,
    pub(super) git_probe: Option<GitProbeFn>,
    pub(super) spawn_file_reference_search: bool,
}

pub(super) struct RuntimeOpts<T = RealmTerminal> {
    pub(super) agent: AgentStore,
    pub(super) terminal: Option<T>,
    pub(super) theme: UiTheme,
    pub(super) selection_metadata: StartupSelectionMetadata,
    /// The time source of the model and its prompts; tests move it by hand.
    pub(super) clock: Clock,
}

impl RuntimeOpts<RealmTerminal> {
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
            git_probe: Some(Arc::new(git_probe::probe) as GitProbeFn),
            spawn_file_reference_search: true,
        };
        Self::build(opts, parts).map_err(|err| io::Error::other(err.to_string()))
    }

    /// The one place a Runtime is put together; `new` and `new_test` differ only in `parts`.
    pub(super) fn build(opts: RuntimeOpts<T>, parts: RuntimeParts) -> ApplicationResult<Self> {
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

    /// Terminal input and the frame Tick. Nothing else wakes the UI: the Agent's Session, its
    /// closing and the background channel are read at the start of each frame.
    fn event_listener_config() -> EventListenerCfg<NoUserEvent> {
        EventListenerCfg::default()
            .crossterm_input_listener(Duration::from_millis(16), 8)
            .tick_interval(FRAME_INTERVAL)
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
}
