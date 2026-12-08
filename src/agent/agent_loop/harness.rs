//! Shared setup for loop-boundary characterization tests (`child_tests`,
//! `root_subagent_tests`): a driver around `run_agent_loop`/`child_task`, plus
//! test doubles that let a test hold a tool call open and observe exactly
//! when it is entered, cancelled and released.
use super::*;
use crate::agent::live_session::{FlushHandle, SessionView, StartupSessionMode};
use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
use crate::auth::CredentialStatus;
use crate::config::ProviderKind;
use crate::project::Project;
use crate::provider::types::ProviderEvent;
use crate::session_store::SessionStore;
use crate::tool::{
    ApprovalRequest, GateRequest, SharedAdmission, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const TIMEOUT: Duration = Duration::from_secs(3);

/// A Cancel naming the latest turn of `session`.
pub(super) fn cancel_latest(session: &Session) -> Action {
    Action::Cancel {
        turn_id: session.current_turn_id(),
    }
}

/// Seeds a Session Log through the store, as a previous run would have left it. It writes a root
/// with no turns too, so such a root can still be resumed.
pub(super) fn seed(store: &SessionStore, session: &Session) {
    crate::session_store::log::seed_log(store, session);
}

/// The sending half of a loop's command channel, addressed to its own Session: every action goes
/// out as a request with a fresh id and no reader for its reply.
pub(super) struct RootCommands {
    root: uuid::Uuid,
    commands: mpsc::UnboundedSender<Command>,
}

impl RootCommands {
    pub(super) fn send(&self, action: Action) -> Result<(), String> {
        self.send_command(Command::request(self.root, action))
    }

    /// Sends `action` to Session `session_id`, a child or one the loop does not know.
    pub(super) fn send_to(&self, session_id: uuid::Uuid, action: Action) -> Result<(), String> {
        self.send_command(Command::request(session_id, action))
    }

    pub(super) fn send_command(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|error| error.to_string())
    }
}

/// A command channel for the loop of Session `root`.
pub(super) fn root_channel(root: uuid::Uuid) -> (RootCommands, mpsc::UnboundedReceiver<Command>) {
    let (commands, receiver) = mpsc::unbounded_channel();
    (RootCommands { root, commands }, receiver)
}

/// Drives one `run_agent_loop` (`root`) or `child_task` (`child`) instance
/// against a private store, without repeating their setup boilerplate at
/// every call site.
pub(super) struct LoopHarness {
    _dir: tempfile::TempDir,
    pub(super) store: SessionStore,
    /// For `root`, the loop's own session id (same as `root`). For `child`,
    /// the synthetic parent id the child session was delegated from.
    pub(super) root: uuid::Uuid,
    /// The loop's own session id: the root's id for `root`, the child's for `child`.
    pub(super) id: uuid::Uuid,
    /// What the loop's Live Session publishes.
    view: Option<SessionView>,
    flush: FlushHandle,
    /// Follows the loop's Live Session without a command to the loop.
    #[cfg(feature = "daemon")]
    pub(super) feed: crate::agent::live_session::attach::FeedHandle,
    commands: mpsc::UnboundedSender<Command>,
    run: JoinHandle<Result<Session, AgentError>>,
    /// Providers the child resolver was asked for, in launch order.
    requested_providers: Arc<std::sync::Mutex<Vec<String>>>,
    /// Scripts a child's terminal event into a root built with a provider switch.
    child_events: Option<mpsc::UnboundedSender<ChildEvent>>,
}

/// How a root harness departs from the defaults.
#[derive(Default)]
pub(super) struct RootOptions {
    /// One tool admission shared by the root's tools and its children (default: separate).
    pub(super) admission: Option<SharedAdmission>,
    /// Script child events through `send_child_event` instead of relying on real children.
    pub(super) script_child_events: bool,
}

impl LoopHarness {
    /// A fresh root loop built with `options`.
    pub(super) fn root_with_options<P, C>(
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        options: RootOptions,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            Arc::default(),
            LoopRules::None,
            CallSettings::default(),
            None,
            options,
        )
    }

    /// A root loop with its own subagent coordinator, wired to `child_provider`.
    pub(super) fn root<P, C>(provider: P, child_provider: Arc<C>, tools: Vec<Arc<dyn Tool>>) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        Self::root_with_skills(provider, child_provider, tools, Arc::default())
    }

    /// A root loop whose submission resolver sees `skills`.
    pub(super) fn root_with_skills<P, C>(
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        skills: Arc<crate::skills::SkillCatalog>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            skills,
            LoopRules::None,
            CallSettings::default(),
            None,
            RootOptions::default(),
        )
    }

    /// A fresh root loop that holds a loaded config in `<dir>/miso.toml`, locked by `locks`.
    pub(super) fn root_with_config<P, C>(
        provider: P,
        child_provider: Arc<C>,
        locks: std::collections::BTreeMap<crate::config::SettingKey, crate::config::EnvLock>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (mut runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let state = crate::config::ConfigState::for_test(locks, &dir.path().join("miso.toml"));
        runtime.change(|draft| draft.live_mut().set_config(Arc::new(state)));
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            Vec::new(),
            Arc::default(),
            LoopRules::None,
            CallSettings::default(),
            None,
            RootOptions::default(),
        )
    }

    /// The `miso.toml` a harness built by `root_with_config` saves to.
    pub(super) fn config_path(&self) -> std::path::PathBuf {
        self._dir.path().join("miso.toml")
    }

    /// A fresh root loop whose Session starts on `model`.
    pub(super) fn root_on_model<P, C>(
        model: crate::config::ModelId,
        provider: P,
        child_provider: Arc<C>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let settings = CallSettings {
            model,
            ..CallSettings::default()
        };
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            Vec::new(),
            Arc::default(),
            LoopRules::None,
            settings,
            None,
            RootOptions::default(),
        )
    }

    /// A fresh root loop with a provider switch that reports `statuses`.
    pub(super) fn root_with_providers<P, C>(
        statuses: Vec<(ProviderKind, CredentialStatus)>,
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let switch = ProviderSwitch::new(
            |_| Box::pin(async { Err(AgentError::Other("no provider to build".into())) }),
            move || statuses.clone(),
        );
        Self::root_with_switch(switch, provider, child_provider, tools)
    }

    /// A fresh root loop that swaps providers through `switch`.
    pub(super) fn root_with_switch<P, C>(
        switch: ProviderSwitch<P>,
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            Arc::default(),
            LoopRules::None,
            CallSettings::default(),
            Some(switch),
            RootOptions::default(),
        )
    }

    /// Delivers `event` to the root; needs a root with scripted child events.
    pub(super) fn send_child_event(&self, event: ChildEvent) {
        self.child_events
            .as_ref()
            .expect("harness built without scripted child events")
            .send(event)
            .unwrap();
    }

    /// Delivers a finished child to the root; needs a root with scripted child events.
    pub(super) fn finish_child(&self, child: Session) {
        self.send_child_event(ChildEvent::Finished {
            delegating_session_id: self.root,
            child_session_id: child.id(),
            result: Ok(child),
        });
    }

    /// Whether the loop has already ended.
    pub(super) fn run_is_finished(&self) -> bool {
        self.run.is_finished()
    }

    /// Providers the child resolver was asked for, in launch order.
    pub(super) fn requested_providers(&self) -> Vec<String> {
        self.requested_providers.lock().unwrap().clone()
    }

    /// A fresh root loop that reads and writes shell Permission Rules through `rules`.
    pub(super) fn root_with_rules<P, C>(
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        rules: LoopRules,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (mut runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        // A root without turns has no log, so rule changes become durable only once the Session
        // holds one. Start from a Session that already does.
        runtime.change(|draft| {
            let id = draft
                .apply_decider(|s| {
                    s.create_pending_user_turn(crate::agent::types::UserMessage::new("seed"))
                })
                .unwrap();
            draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
            let selected = draft.apply_certain_decider(|s| s.select_ready_user_turns());
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&selected))
                .unwrap();
        });
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            Arc::default(),
            rules,
            CallSettings::default(),
            None,
            RootOptions::default(),
        )
    }

    /// A root loop with a seeded turn (so its log is open) and a handle on that log's writer, so a
    /// test can arm a background write failure after the loop is running.
    pub(super) fn root_with_writer_faults<P, C>(
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
    ) -> (Self, crate::session_store::log::WriterFaults)
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (mut runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        // The first durable commit opens the log, which the fault handle needs.
        runtime.change(|draft| crate::agent::live_session::add_turn(draft, "seed"));
        runtime.flush_blocking_for_test().unwrap();
        let faults = runtime.writer_faults_for_test();
        let harness = Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            Arc::default(),
            LoopRules::None,
            CallSettings::default(),
            None,
            RootOptions::default(),
        );
        (harness, faults)
    }

    /// A root loop resumed from a pre-seeded, already-persisted session: `store`
    /// (rooted at `dir`, kept alive for the harness's lifetime) must already hold
    /// a record for `session_id`, written via the public `Session`/`LiveSession`
    /// API before this call. This is the counterpart to `root`'s always-fresh
    /// `StartupSessionMode::New`, for tests that need to seed durable state (a
    /// pending skill request, unread file references, ...) before the loop starts
    /// driving it, so activation (`prepare_activated_session`) runs through the
    /// real startup path instead of being called directly.
    pub(super) fn root_resumed<P, C>(
        dir: tempfile::TempDir,
        store: SessionStore,
        session_id: uuid::Uuid,
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        Self::root_resumed_with_rules(
            dir,
            store,
            session_id,
            provider,
            child_provider,
            tools,
            LoopRules::None,
        )
    }

    pub(super) fn root_resumed_with_rules<P, C>(
        dir: tempfile::TempDir,
        store: SessionStore,
        session_id: uuid::Uuid,
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        rules: LoopRules,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        let (runtime, session_view) =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(session_id)).unwrap();
        Self::spawn_root(
            dir,
            store,
            runtime,
            session_view,
            provider,
            child_provider,
            tools,
            Arc::default(),
            rules,
            CallSettings::default(),
            None,
            RootOptions::default(),
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "test harness setup is explicit and a parameter struct adds no clarity"
    )]
    fn spawn_root<P, C>(
        dir: tempfile::TempDir,
        store: SessionStore,
        mut runtime: LiveSession,
        view: SessionView,
        provider: P,
        child_provider: Arc<C>,
        tools: Vec<Arc<dyn Tool>>,
        skills: Arc<crate::skills::SkillCatalog>,
        rules: LoopRules,
        settings: CallSettings,
        providers: Option<ProviderSwitch<P>>,
        options: RootOptions,
    ) -> Self
    where
        P: Provider + Send + Sync + 'static,
        C: Provider + Send + Sync + 'static,
    {
        // Like production, every root holds a loaded config, unless the caller published one.
        if runtime.session().live().config().is_none() {
            let state = crate::config::ConfigState::for_test(
                Default::default(),
                &dir.path().join("miso.toml"),
            );
            runtime.change(|draft| draft.live_mut().set_config(Arc::new(state)));
        }
        let flush = runtime.flush_handle();
        #[cfg(feature = "daemon")]
        let feed = runtime.feed_handle();
        let session = view.observe();
        let root = session.id();
        let child_shell_rules = rules
            .reader()
            .cloned()
            .unwrap_or_else(ShellPermissions::prompt_always);
        let catalog = Arc::new(AgentCatalog::default());
        let factory_store = store.clone();
        let factory_catalog = catalog.clone();
        let admission = options.admission;
        let child_admission = admission
            .clone()
            .unwrap_or_else(|| SharedAdmission::new(NonZeroUsize::new(4).unwrap()));
        let requested_providers = Arc::new(std::sync::Mutex::new(Vec::new()));
        let requested_log = requested_providers.clone();
        let mut children = RootSubagents::new(
            root,
            Box::new(move |id| {
                let child_provider = child_provider.clone();
                let requested_log = requested_log.clone();
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: child_admission.clone(),
                        max_concurrent: 4,
                        shell_rules: child_shell_rules.clone(),
                    },
                    move |requested| {
                        let provider = child_provider.clone();
                        requested_log.lock().unwrap().push(requested);
                        async move { Ok(provider) }
                    },
                )
            }),
        );
        // A harness with a provider switch, or one asked to, scripts child events.
        let child_events = (providers.is_some() || options.script_child_events).then(|| {
            let (events_tx, events_rx) = mpsc::unbounded_channel();
            children.replace_events(events_rx);
            events_tx
        });
        let mut registry = ToolRegistry::default();
        registry
            .register_all(delegation_tools(&catalog, children.binding()))
            .unwrap();
        registry.register_all(tools).unwrap();
        let (commands, input) = mpsc::unbounded_channel();
        // Like a Host, which follows the one config owner its roots share.
        let config =
            runtime.session().live().config().map(|state| {
                crate::agent::config_owner::ConfigOwner::new((**state).clone()).follow()
            });
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            settings,
            skills,
            wiring: LoopWiring {
                config,
                admission,
                catalog: Some(catalog),
                subagents: Some(children),
                rules,
                provider_switch: providers,
                ..LoopWiring::default()
            },
            ..LoopConfig::new(input, provider, runtime, Arc::new(registry))
        }));
        Self {
            _dir: dir,
            store,
            root,
            id: root,
            view: Some(view),
            flush,
            #[cfg(feature = "daemon")]
            feed,
            commands,
            run,
            requested_providers,
            child_events,
        }
    }

    /// A fresh delegated child session, driven directly by `child_task`.
    pub(super) fn child<P: Provider + Send + Sync + 'static>(
        assignment: &str,
        provider: P,
        tools: Vec<Arc<dyn Tool>>,
        limits: ToolLimits,
    ) -> Self {
        Self::child_with_rules(
            assignment,
            provider,
            tools,
            limits,
            ShellPermissions::prompt_always(),
        )
    }

    /// A child whose loop can read the root's shell Permission Rules (never write them).
    pub(super) fn child_with_rules<P: Provider + Send + Sync + 'static>(
        assignment: &str,
        provider: P,
        tools: Vec<Arc<dyn Tool>>,
        limits: ToolLimits,
        shell_rules: ShellPermissions,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let parent = uuid::Uuid::new_v4();
        let session = Session::delegated_from(
            Session::default(),
            DelegationMetadata::new(
                parent,
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: assignment.into(),
                },
                "inspection".into(),
            ),
        );
        let id = session.id();
        let (runtime, session_view) = LiveSession::start_child(store.clone(), session).unwrap();
        let flush = runtime.flush_handle();
        #[cfg(feature = "daemon")]
        let feed = runtime.feed_handle();
        let mut registry = ToolRegistry::default();
        registry.register_all(tools).unwrap();
        let settings = crate::agent::definitions::ChildSettings {
            call_settings: CallSettings::default(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools: registry,
        };
        let (commands, input) = mpsc::unbounded_channel();
        let run = tokio::spawn(child_task(
            input,
            provider,
            runtime,
            settings,
            limits,
            SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
            shell_rules,
            None,
        ));
        Self {
            _dir: dir,
            store,
            root: parent,
            id,
            view: Some(session_view),
            flush,
            #[cfg(feature = "daemon")]
            feed,
            commands,
            run,
            requested_providers: Arc::default(),
            child_events: None,
        }
    }

    /// Sends `action` to the loop's own Session as a request with a fresh id and no reader for
    /// its reply.
    /// The Session is the one the loop publishes now, which `/clear` replaces.
    pub(super) fn send(&self, action: Action) {
        drop(self.request(action));
    }

    /// Like `send`, returning the receiver of the request's reply.
    pub(super) fn request(
        &self,
        action: Action,
    ) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
        let session_id = self
            .view
            .as_ref()
            .map_or(self.id, |view| view.observe().id());
        self.request_to(session_id, action)
    }

    /// Like `request`, addressed to Session `session_id`, a child or one the loop does not know.
    pub(super) fn request_to(
        &self,
        session_id: uuid::Uuid,
        action: Action,
    ) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
        let (reply, receiver) = crate::agent::protocol::ReplySender::channel();
        self.send_command(Command::Request {
            request_id: uuid::Uuid::new_v4(),
            session_id,
            reply,
            action,
        });
        receiver
    }

    /// A Cancel naming the latest turn of the Session the loop publishes now.
    pub(super) fn cancel_action(&self) -> Action {
        self.view.as_ref().map_or(
            Action::Cancel {
                turn_id: uuid::Uuid::nil(),
            },
            |v| cancel_latest(&v.observe()),
        )
    }

    /// Sends `action` to Session `session_id`, a child or one the loop does not know.
    pub(super) fn send_to(&self, session_id: uuid::Uuid, action: Action) {
        self.send_command(Command::request(session_id, action));
    }

    pub(super) fn send_command(&self, command: Command) {
        self.commands.send(command).unwrap();
    }

    /// What the loop's Live Session publishes.
    pub(super) fn view(&self) -> &SessionView {
        self.view.as_ref().expect("the view was dropped")
    }

    /// Waits until the published Session satisfies `pred` and returns it. Errors, the mode and
    /// restorations are read from it, not from events.
    pub(super) async fn session_until(
        &mut self,
        pred: impl FnMut(&crate::agent::types::Session) -> bool,
    ) -> crate::agent::types::Session {
        let view = self.view.as_mut().expect("the view was dropped");
        let held = tokio::time::timeout(TIMEOUT, view.wait_for(pred))
            .await
            .expect("published Session reached the expected state");
        assert!(
            held,
            "the view closed before the published Session reached the expected state"
        );
        self.view().observe()
    }

    /// Waits until the loop's latest durable state is on disk. Reads of the store go through
    /// this, because the log writer writes in the background.
    pub(super) async fn flush(&self) {
        self.flush.flush().await.unwrap();
    }

    /// The durable record for `id`: the root's own record for a root harness,
    /// or a child record (looked up under `root`, the synthetic parent) otherwise.
    /// Flushes first.
    pub(super) async fn record(&self, id: uuid::Uuid) -> Session {
        self.flush().await;
        self.store
            .read(id)
            .or_else(|_| self.store.read_child(self.root, id))
            .expect("session record")
            .session
    }

    /// Drops the UI's view, as a vanished UI would.
    pub(super) fn drop_view(&mut self) {
        self.view = None;
    }

    /// Awaits the loop's end.
    pub(super) async fn run_ended(&mut self) -> Result<Session, AgentError> {
        tokio::time::timeout(TIMEOUT, &mut self.run)
            .await
            .expect("loop did not finish in time")
            .expect("agent loop panicked")
    }
}

/// Each `stream()` call hands the test a fresh event channel to drive, so a
/// test can interleave other setup (corrupting a file, releasing a tool)
/// between individual provider events within one call.
pub(super) struct ChannelProvider(
    pub(super) mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>,
);
impl Provider for ChannelProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = self.0.send(tx);
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

/// A tool that blocks until released, notifying distinct signals for "entered"
/// (permission granted, execution began) and "signalled" (cancellation was
/// observed while still waiting to be released). It always finishes `Ok`,
/// cancelled or not, so a cancelled-but-cooperative tool settles as `Completed`
/// rather than `Interrupted` — matching a real commit-style tool.
pub(super) struct HoldTool {
    definition: ToolDefinition,
    pub(super) entered: Arc<Notify>,
    pub(super) signalled: Arc<Notify>,
    pub(super) release: Arc<Notify>,
    executions: Arc<AtomicUsize>,
    approval: Option<ApprovalRequest>,
    output: ToolOutput,
}
impl HoldTool {
    pub(super) fn new(name: &str) -> Self {
        Self {
            definition: ToolDefinition {
                name: name.into(),
                description: "test".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            entered: Arc::new(Notify::new()),
            signalled: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            executions: Arc::new(AtomicUsize::new(0)),
            approval: None,
            output: "held".into(),
        }
    }

    /// Makes the tool approval-gated: `permission()` then blocks (before
    /// `entered` fires) until the loop has approved the call
    /// (`Action::ToolApproval`) or a permission rule has.
    pub(super) fn approval(mut self, approval: ApprovalRequest) -> Self {
        self.approval = Some(approval);
        self
    }

    /// The output returned once released (default: the text `"held"`).
    pub(super) fn output(mut self, output: impl Into<ToolOutput>) -> Self {
        self.output = output.into();
        self
    }

    /// How many times `execute` has been called. Lets a test assert a retried
    /// checkpoint replays a captured result instead of re-invoking the tool.
    pub(super) fn executions(&self) -> usize {
        self.executions.load(Ordering::SeqCst)
    }
}
#[async_trait::async_trait]
impl Tool for HoldTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        context
            .permission(GateRequest {
                approval: self.approval.clone(),
                ..GateRequest::new(args)
            })
            .await?;
        self.entered.notify_one();
        tokio::select! {
            _ = context.cancelled() => {
                self.signalled.notify_one();
                self.release.notified().await;
            }
            _ = self.release.notified() => {}
        }
        Ok(self.output.clone())
    }
}
