use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::{LiveSession, LiveSessionError, SessionView, StartupTarget};
use crate::agent::loop_task::agent_task_with_subagents;
use crate::agent::protocol::{AgentError, Command};
use crate::agent::shell_permissions::{SessionRuleWriter, ShellPermissions, ShellRules};
use crate::agent::types::{CallSettings, Session};
use crate::agent::workspace_scope::{ReadRoot, WorkspaceScope};
use crate::config::{Config, ToolLimits};
use crate::project::ProjectContext;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::session_store::{SessionStore, SessionStoreError};
use crate::ui::realm::{ModeCatalogEntry, Model, PermissionsOverview, StartupSelectionMetadata};
use crate::ui::store::AgentStore;
use crate::ui::theme::UiTheme;

pub struct MisoApp {
    ui: MisoUi,
    agent: MisoAgent,
}

impl MisoApp {
    pub fn new(inputs: MisoAppInputs<'_>) -> io::Result<Self> {
        let MisoAppInputs {
            theme,
            provider,
            initial_settings,
            session_store,
            startup_target,
            config,
            prompt_modes,
            project,
            auth_path,
            config_path,
        } = inputs;
        let read_roots = ReadRoot::resolve_all(&config.permissions.read_roots);
        let config_shell_rules =
            crate::agent::shell_permissions::ShellRules::lenient(config.permissions.shell.clone());
        let current_theme = if config.theme.trim().is_empty() {
            "default".to_string()
        } else {
            config.theme.clone()
        };

        let mode_entries = prompt_modes
            .modes()
            .iter()
            .map(|mode| ModeCatalogEntry::new(mode.id(), mode.label()))
            .collect();
        Ok(Self {
            ui: MisoUi {
                theme,
                catalog: project.agents.clone(),
                selection_metadata: StartupSelectionMetadata {
                    skills: project.skills.clone(),
                    provider_profile: config.model.provider().to_string(),
                    current_model: StartupSelectionMetadata::picker_model_name(&config.model),
                    current_theme,
                    current_working_directory: project.origin.workspace_root.display().to_string(),
                    modes: mode_entries,
                    current_mode: config.mode.clone(),
                    file_reference_git_timeout_ms: config.file_reference_git_timeout_ms,
                    permissions: PermissionsOverview {
                        defaults: crate::agent::shell_permissions::default_rules(),
                        config: config_shell_rules.iter().cloned().collect(),
                        config_path,
                        read_roots: read_roots
                            .iter()
                            .map(|root| root.path().to_path_buf())
                            .collect(),
                    },
                },
            },
            agent: MisoAgent::new(
                provider,
                initial_settings,
                session_store,
                startup_target,
                prompt_modes,
                config.mode.clone(),
                project,
                config.tools.limits.clone(),
                config_shell_rules,
                read_roots.clone(),
                config.model.provider().to_string(),
                auth_path,
                config.agents.max_concurrent,
            )?,
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let (agent_cmd_tx, agent_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let shutdown_tx = agent_cmd_tx.clone();
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signals = shutdown_on_signals(shutdown_tx.clone(), quit.clone(), hard_exit)?;

        let (view, agent_handle) = self.agent.spawn(agent_cmd_rx);
        let ui_result = self.ui.run(AgentStore::new(view, agent_cmd_tx), quit).await;

        let _ = shutdown_tx.send(Command::Shutdown);
        match finish_agent(signals, agent_handle).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(err) if !err.is_cancelled() => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(_) => {}
        }

        ui_result
    }
}

pub struct MisoAppInputs<'a> {
    pub theme: UiTheme,
    pub provider: ActiveProvider,
    pub initial_settings: CallSettings,
    pub session_store: SessionStore,
    pub startup_target: StartupTarget,
    pub config: &'a Config,
    pub prompt_modes: PromptModeRegistry,
    pub project: Arc<ProjectContext>,
    pub auth_path: PathBuf,
    /// The `miso.toml` the config was read from, shown beside the Config permission rules.
    pub config_path: PathBuf,
}

pub struct MisoUi {
    theme: UiTheme,
    catalog: Arc<AgentCatalog>,
    selection_metadata: StartupSelectionMetadata,
}

impl MisoUi {
    pub async fn run(
        self,
        agent: AgentStore,
        quit: Arc<std::sync::atomic::AtomicBool>,
    ) -> io::Result<()> {
        let theme = self.theme;
        let selection_metadata = self.selection_metadata;
        let catalog = self.catalog;
        tokio::task::spawn_blocking(move || {
            let mut model = Model::new_with_io(agent, theme, selection_metadata)?;
            model.set_agent_catalog(catalog);
            model.set_external_quit(quit);
            model.run()
        })
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
    }
}

pub struct MisoAgent {
    provider: ActiveProvider,
    initial_settings: CallSettings,
    initial_session: Session,
    live_session: LiveSession,
    /// What the UI reads: the Session `live_session` publishes.
    view: SessionView,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the Session runs in.
    project: Arc<ProjectContext>,
    tool_limits: ToolLimits,
    /// Read handle on Default, Config and Session shell rules; cloned into the shell tool.
    shell_permissions: ShellPermissions,
    /// Read-only workspaces from config; the `read` tool may open files there.
    read_roots: Vec<ReadRoot>,
    /// The only write access to the Session rules; held by the root loop.
    rule_writer: SessionRuleWriter,
    provider_identity: String,
    auth_path: PathBuf,
    max_children: usize,
}

impl MisoAgent {
    #[expect(
        clippy::too_many_arguments,
        reason = "Agent startup dependencies are explicit and constructing a second inputs struct adds no domain value."
    )]
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        session_store: SessionStore,
        startup_target: StartupTarget,
        prompt_modes: PromptModeRegistry,
        initial_mode_id: String,
        project: Arc<ProjectContext>,
        tool_limits: ToolLimits,
        config_shell_rules: ShellRules,
        read_roots: Vec<ReadRoot>,
        provider_identity: String,
        auth_path: PathBuf,
        max_children: usize,
    ) -> io::Result<Self> {
        let (live_session, view) =
            LiveSession::start(session_store, startup_target).map_err(map_live_session_error)?;
        let mut initial_session = live_session.session().clone();
        initial_session.replace_settings(initial_settings.clone());
        let (shell_permissions, rule_writer) = ShellPermissions::new(
            config_shell_rules,
            initial_session.shell_rules().clone(),
            WorkspaceScope::new(project.origin.workspace_root.clone()).with_read_roots(&read_roots),
        );
        Ok(Self {
            provider,
            initial_settings,
            initial_session,
            live_session,
            view,
            prompt_modes,
            initial_mode_id,
            project,
            tool_limits,
            shell_permissions,
            read_roots,
            rule_writer,
            provider_identity,
            auth_path,
            max_children,
        })
    }

    /// Starts the Agent loop and hands back what the UI reads. The Agent keeps no view of its
    /// own: it exits once the UI drops this one.
    fn spawn(
        self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> (SessionView, JoinHandle<Result<(), AgentError>>) {
        let view = self.view;
        let handle = tokio::spawn(async move {
            let registry = crate::agent::loop_task::runtime_tools(
                self.project.origin.workspace_root.clone(),
                self.project.env.shell(),
                self.project.env.clone(),
                &self.tool_limits,
                self.project.skills.clone(),
                &self.read_roots,
                self.shell_permissions.clone(),
            )?;
            let provider = Arc::new(self.provider);
            let providers = ProviderPool::new(
                &self.provider_identity,
                provider.clone(),
                self.auth_path.clone(),
            );
            agent_task_with_subagents(
                command_rx,
                provider,
                providers,
                self.auth_path,
                self.initial_settings,
                self.initial_session,
                self.live_session,
                self.prompt_modes,
                self.initial_mode_id,
                self.project.instructions.clone(),
                Arc::new(registry),
                self.tool_limits,
                self.project.agents.clone(),
                self.max_children,
                self.shell_permissions,
                self.rule_writer,
                self.project.skills.clone(),
            )
            .await
        });
        (view, handle)
    }
}

/// Turns SIGHUP (terminal closed) and SIGTERM into `Command::Shutdown`, so each loop saves its
/// last published Session and exits, and tells the UI to quit even with an unsent draft. A second
/// signal means the shutdown is stuck: `hard_exit` runs. The handlers are registered before this
/// returns, so a signal that arrives right after cannot take the default action.
#[cfg(unix)]
fn shutdown_on_signals(
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    quit: Arc<std::sync::atomic::AtomicBool>,
    hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(tokio::spawn(async move {
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
        }
        let _ = commands.send(Command::Shutdown);
        quit.store(true, std::sync::atomic::Ordering::SeqCst);
        // The handlers stay installed, so a second signal arrives here instead of killing us.
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
        }
        hard_exit();
    }))
}

#[cfg(not(unix))]
fn shutdown_on_signals(
    _commands: tokio::sync::mpsc::UnboundedSender<Command>,
    _quit: Arc<std::sync::atomic::AtomicBool>,
    _hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    Ok(tokio::spawn(async {}))
}

/// Waits for the Agent to finish shutting down. The signal forwarder stays alive meanwhile, so a
/// second SIGTERM/SIGHUP still reaches `hard_exit` while a hung Agent is awaited; tokio never
/// restores default signal handling, so aborting the forwarder earlier would swallow it.
async fn finish_agent<T>(
    signals: JoinHandle<()>,
    agent: impl std::future::Future<Output = T>,
) -> T {
    let result = agent.await;
    signals.abort();
    result
}

/// How long `hard_exit` waits for the terminal to be given back before leaving anyway.
const HARD_EXIT_RESTORE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// Leaves at once, after giving the terminal back.
fn hard_exit() {
    hard_exit_with(
        || {
            let _ = crate::ui::realm::restore_terminal_modes(true, true);
        },
        HARD_EXIT_RESTORE_TIMEOUT,
        || std::process::exit(1),
    );
}

/// Runs `restore` on its own thread and exits after it finishes or `timeout`, whichever comes
/// first: restoring takes std's stdout lock, which a UI thread stuck in a write may never release.
fn hard_exit_with(
    restore: impl FnOnce() + Send + 'static,
    timeout: std::time::Duration,
    exit: impl FnOnce(),
) {
    let (done, finished) = std::sync::mpsc::channel();
    // If the thread cannot be created there is nothing to wait for; exit anyway.
    if std::thread::Builder::new()
        .spawn(move || {
            restore();
            let _ = done.send(());
        })
        .is_ok()
    {
        let _ = finished.recv_timeout(timeout);
    }
    exit();
}

fn map_live_session_error(err: LiveSessionError) -> io::Error {
    match err {
        LiveSessionError::Store(store_err) => map_session_store_error(store_err),
        LiveSessionError::NoStoredSessionForProject { .. } => {
            io::Error::new(io::ErrorKind::NotFound, err.to_string())
        }
    }
}

fn map_session_store_error(err: SessionStoreError) -> io::Error {
    match err {
        SessionStoreError::Io(err) => err,
        SessionStoreError::NotFound { .. } => io::Error::new(io::ErrorKind::NotFound, err),
        SessionStoreError::Parse(_)
        | SessionStoreError::Validation(_)
        | SessionStoreError::UnsupportedFormat { .. }
        | SessionStoreError::OnlyUnsupportedSessions { .. } => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::live_session::StartupSessionMode;
    use crate::auth::SecretValue;
    use crate::project::{ClientEnv, UserPaths};
    use crate::provider::openai::OpenAiProvider;
    use std::num::NonZeroUsize;
    use std::path::Path;

    /// What `resolve_startup` makes of a launch directory, with the New startup target.
    struct Startup {
        _tmp: tempfile::TempDir,
        launch: PathBuf,
        store: SessionStore,
        target: StartupTarget,
        context: Arc<ProjectContext>,
    }

    fn resolve(
        user_dir: &Path,
        launch: &Path,
        mode: StartupSessionMode,
    ) -> crate::startup::Startup {
        crate::startup::resolve_startup(
            user_dir.join("state"),
            &UserPaths {
                config_path: user_dir.join("miso.toml"),
                home: None,
            },
            ClientEnv::from_vars([("SHELL", "/bin/sh")]),
            &ToolLimits::default(),
            launch,
            mode,
        )
        .unwrap()
    }

    impl Startup {
        fn new() -> Self {
            Self::with_launch(|root| root.to_path_buf())
        }

        fn with_launch(launch: impl FnOnce(&Path) -> PathBuf) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("work");
            std::fs::create_dir_all(&root).unwrap();
            let launch = launch(&root);
            std::fs::create_dir_all(&launch).unwrap();
            let launch = launch.canonicalize().unwrap();
            let resolved = resolve(tmp.path(), &launch, StartupSessionMode::New);
            Self {
                _tmp: tmp,
                launch,
                store: resolved.store,
                target: resolved.target,
                context: Arc::new(resolved.context),
            }
        }

        fn target(&self) -> StartupTarget {
            self.target.clone()
        }

        fn agent(&self, target: StartupTarget) -> MisoAgent {
            self.agent_with(target, PromptModeRegistry::built_in(), "code")
        }

        fn agent_with(
            &self,
            target: StartupTarget,
            modes: PromptModeRegistry,
            mode_id: &str,
        ) -> MisoAgent {
            MisoAgent::new(
                ActiveProvider::OpenAi(
                    OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
                ),
                CallSettings::default(),
                self.store.clone(),
                target,
                modes,
                mode_id.to_string(),
                self.context.clone(),
                ToolLimits::default(),
                ShellRules::default(),
                Vec::new(),
                crate::config::OPENAI_API_KEY_PROVIDER.into(),
                PathBuf::from("/unused/auth.json"),
                4,
            )
            .unwrap()
        }
    }

    /// Signals are process-wide, so the tests that raise them must not overlap.
    #[cfg(unix)]
    static SIGNAL_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(unix)]
    #[tokio::test]
    async fn a_second_signal_exits_hard_while_the_agent_is_still_shutting_down() {
        let _serial = SIGNAL_TESTS.lock().await;
        let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hard, hard_exited) = tokio::sync::oneshot::channel();
        let forwarder = shutdown_on_signals(commands, quit.clone(), move || {
            let _ = hard.send(());
        })
        .unwrap();
        // SAFETY: raising a signal in this process has no memory-safety preconditions.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(2), received.recv())
            .await
            .expect("the first signal reaches the agent");
        assert!(quit.load(std::sync::atomic::Ordering::SeqCst));

        // The UI has returned; the agent shutdown never completes.
        let (_release, hung) = tokio::sync::oneshot::channel::<()>();
        let waiting = tokio::spawn(finish_agent(forwarder, async move {
            let _ = hung.await;
        }));
        tokio::task::yield_now().await;
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(2), hard_exited)
            .await
            .expect("a second signal exits hard during agent shutdown")
            .unwrap();
        waiting.abort();
    }

    #[test]
    fn hard_exit_leaves_within_the_timeout_when_restoring_the_terminal_blocks() {
        let (exited, exit_seen) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        hard_exit_with(
            || std::thread::sleep(std::time::Duration::from_secs(30)),
            std::time::Duration::from_millis(50),
            move || exited.send(()).unwrap(),
        );
        exit_seen.try_recv().expect("exit was called");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn hard_exit_restores_the_terminal_before_leaving() {
        let (order, seen) = std::sync::mpsc::channel();
        let restored = order.clone();
        hard_exit_with(
            move || restored.send("restore").unwrap(),
            std::time::Duration::from_secs(5),
            move || order.send("exit").unwrap(),
        );
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), ["restore", "exit"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signals_shut_the_agent_down_quit_the_ui_and_a_second_one_exits_hard() {
        let _serial = SIGNAL_TESTS.lock().await;
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
            let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (hard, hard_exited) = tokio::sync::oneshot::channel();
            let forwarder = shutdown_on_signals(commands, quit.clone(), move || {
                let _ = hard.send(());
            })
            .unwrap();
            // The handlers are registered, so the signal is caught instead of ending the test.
            // SAFETY: raising a signal in this process has no memory-safety preconditions.
            assert_eq!(unsafe { libc::raise(signal) }, 0);
            let command = tokio::time::timeout(std::time::Duration::from_secs(2), received.recv())
                .await
                .expect("the signal reaches the agent as a command");
            assert!(matches!(command, Some(Command::Shutdown)), "{command:?}");
            assert!(quit.load(std::sync::atomic::Ordering::SeqCst));

            assert_eq!(unsafe { libc::raise(signal) }, 0);
            tokio::time::timeout(std::time::Duration::from_secs(2), hard_exited)
                .await
                .expect("a second signal exits hard")
                .unwrap();
            forwarder.await.unwrap();
        }
    }

    #[tokio::test]
    async fn app_runtime_handles_root_question_and_delivers_two_children() {
        use crate::agent::types::{ResultDeliveryState, Turn};
        use serde_json::{Value, json};
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
        Mock::given(method("POST"))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                requests_tx.send(body.clone()).unwrap();
                let root = body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == "spawn_agent");
                let continued = body["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["type"] == "function_call_output");
                let mut events = Vec::new();
                if root && !continued {
                    events.push(json!({"type":"response.output_item.added", "item":{
                        "type":"function_call", "id":"question", "call_id":"question",
                        "name":"question"
                    }}));
                    events.push(json!({"type":"response.output_item.done", "item":{
                        "type":"function_call", "id":"question",
                        "arguments": json!({"questions":[{"id":"scope", "question":"Continue?", "options":[{"label":"Yes"}]}]}).to_string()
                    }}));
                    for number in 1..=2 {
                        let id = format!("child_{number}");
                        events.push(json!({"type":"response.output_item.added", "item":{
                            "type":"function_call", "id":id, "call_id":id,
                            "name":"spawn_agent"
                        }}));
                        events.push(json!({"type":"response.output_item.done", "item":{
                            "type":"function_call", "id":id,
                            "arguments": json!({"description":format!("Child {number}"),
                                "prompt":format!("Complete assignment {number}")}).to_string()
                        }}));
                    }
                } else {
                    events.push(json!({"type":"response.output_text.delta",
                        "delta":if root { "root continues" } else { "child completed" }}));
                }
                events.push(json!({"type":"response.completed"}));
                let stream = events
                    .into_iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect::<String>();
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(stream)
            })
            .mount(&server)
            .await;
        let startup = Startup::new();
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenAi,
                "openai/gpt-6.1-sol",
            ),
            ..Config::default()
        };
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider: ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key_at(SecretValue::from("test"), server.uri()).unwrap(),
            ),
            initial_settings: CallSettings::default(),
            session_store: startup.store.clone(),
            startup_target: startup.target(),
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            project: startup.context.clone(),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();
        let root_id = app.agent.initial_session.id();
        let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (view, task) = app.agent.spawn(command_rx);
        command_tx
            .send(Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "Delegate two assignments and continue".into(),
            })
            .unwrap();
        let first_request =
            tokio::time::timeout(std::time::Duration::from_secs(5), requests_rx.recv())
                .await
                .unwrap()
                .unwrap();
        for name in ["spawn_agent", "stop_agent", "skill", "todo", "question"] {
            assert!(
                first_request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == name),
                "app must advertise {name}"
            );
        }
        // Everything the UI shows, children included, is read from the published Session.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut view = view;
            let mut delivered = false;
            let mut question_completed = false;
            let mut children_settled = false;
            assert!(view.wait_for(|session| {
                // The root's question waits in its Session until it is answered:
                // decline it as soon as it is listed, then wait for it to settle.
                if let Some((tool_item_id, _)) = session.asked_questions().into_iter().next() {
                    command_tx.send(Command::QuestionResponse(crate::agent::protocol::QuestionResponse {
                        id: crate::agent::protocol::QuestionId { session_id: root_id, tool_item_id },
                        reply: crate::agent::question::QuestionReply::Declined {},
                    })).unwrap();
                }
                question_completed |= session.turns().iter().map(|turn| &**turn).any(|turn| matches!(turn,
                    Turn::Assistant(turn) if turn.items().iter().any(|item| matches!(&**item,
                        crate::agent::types::Item::Tool(tool)
                            if tool.name() == "question" && tool.status() == crate::agent::types::ToolItemStatus::Completed))));
                let results = session.turns().iter().map(|turn| &**turn).filter(|turn| matches!(turn,
                    Turn::DelegatedResult(turn) if turn.attribution().delivery == ResultDeliveryState::Accepted)).count();
                let continued = session.turns().iter().map(|turn| &**turn).any(|turn| matches!(turn,
                    Turn::Assistant(turn) if turn.response_text().contains("root continues")));
                delivered |= results == 2 && continued;
                // The root lists both children, nested in its live state, once they settle.
                children_settled |= session.live().children().iter()
                    .filter(|(_, child)| child.delegation().is_some_and(|d| d.is_settled()))
                    .count() == 2;
                delivered && question_completed && children_settled
            }).await);
        }).await.expect("app must finish both delegated assignments");
        let mut child_requests = 0;
        while let Ok(request) = requests_rx.try_recv() {
            let names = request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect::<Vec<_>>();
            if !names.contains(&"spawn_agent") {
                child_requests += 1;
                assert!(
                    !names.contains(&"question"),
                    "children cannot ask questions"
                );
                assert!(names.contains(&"todo") && names.contains(&"skill"));
            }
        }
        assert_eq!(child_requests, 2);
        command_tx.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            task.await.unwrap().unwrap();
        })
        .await
        .expect("app shutdown must join the runtime");
    }

    #[test]
    fn nested_git_startup_scopes_tools_and_picker_to_the_whole_worktree() {
        let startup = Startup::with_launch(|root| {
            crate::project::test_git::git(root, &["init", "-q"]);
            std::fs::write(root.join("sibling.txt"), "sibling").unwrap();
            root.join("nested")
        });
        let root = startup.launch.parent().unwrap().to_path_buf();
        let config = Config::default();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider: ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            initial_settings: CallSettings::default(),
            session_store: startup.store.clone(),
            startup_target: startup.target(),
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            project: startup.context.clone(),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(app.agent.project.origin.workspace_root, root);
        assert_eq!(app.agent.project.origin.launch_directory, startup.launch);
        assert_eq!(
            app.ui.selection_metadata.current_working_directory,
            root.display().to_string()
        );
        let resolver =
            crate::tool::WorkspaceResolver::new(&app.agent.project.origin.workspace_root).unwrap();
        assert_eq!(
            resolver.resolve("sibling.txt").unwrap().execution_path(),
            root.join("sibling.txt")
        );
        assert_eq!(
            resolver.resolve("new.txt").unwrap().execution_path(),
            root.join("new.txt")
        );
        let outside = startup._tmp.path().join("outside.txt");
        assert!(matches!(
            resolver.resolve(outside),
            Err(crate::tool::ToolFailure::OutsideWorkspace)
        ));
    }

    #[test]
    fn app_construction_passes_selection_metadata_into_ui_state() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenRouter,
                "moonshotai/kimi-k2.6",
            ),
            tools: crate::config::ToolsConfig {
                limits: ToolLimits {
                    concurrent_tools: NonZeroUsize::new(2).unwrap(),
                    ..ToolLimits::default()
                },
            },
            ..Config::default()
        };

        let startup = Startup::new();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model(
                "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
            ),
            session_store: startup.store.clone(),
            startup_target: startup.target(),
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            project: startup.context.clone(),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(
            app.ui.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            app.ui.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
        assert_eq!(app.ui.selection_metadata.current_mode, "code");
        assert_eq!(
            app.ui.selection_metadata.current_working_directory,
            startup.launch.display().to_string()
        );
        assert_eq!(app.agent.project.env.shell(), PathBuf::from("/bin/sh"));
        assert_eq!(app.agent.tool_limits.concurrent_tools.get(), 2);
        assert_eq!(
            app.ui
                .selection_metadata
                .modes
                .iter()
                .map(|mode| (mode.id.as_str(), mode.label.as_str()))
                .collect::<Vec<_>>(),
            [("code", "Code"), ("plan", "Plan")]
        );
    }

    #[test]
    fn app_construction_passes_startup_metadata_into_ui_state() {
        let provider = ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        );
        let config = Config {
            model: crate::config::ModelId::from_legacy(
                crate::config::ProviderKind::OpenRouter,
                "moonshotai/kimi-k2.6",
            ),
            theme: "catppuccin".to_string(),
            ..Config::default()
        };

        let startup = Startup::new();
        let app = MisoApp::new(MisoAppInputs {
            theme: crate::ui::theme::default_theme(),
            provider,
            initial_settings: CallSettings::with_model(
                "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
            ),
            session_store: startup.store.clone(),
            startup_target: startup.target(),
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            project: startup.context.clone(),
            auth_path: PathBuf::from("/unused/auth.json"),
            config_path: PathBuf::from("/unused/miso.toml"),
        })
        .unwrap();

        assert_eq!(
            app.ui.selection_metadata.provider_profile,
            crate::config::OPENROUTER_PROVIDER
        );
        assert_eq!(
            app.ui.selection_metadata.current_model,
            "moonshotai/kimi-k2.6"
        );
        assert_eq!(app.ui.selection_metadata.current_theme, "catppuccin");
        assert!(
            !app.ui
                .selection_metadata
                .current_working_directory
                .is_empty()
        );
    }

    #[test]
    fn miso_agent_uses_configured_call_settings() {
        let startup = Startup::new();
        let settings = CallSettings {
            model: "openai/o3-mini".parse().unwrap(),
            reasoning_effort: Some(crate::agent::types::Effort::High),
        };

        let agent = MisoAgent::new(
            ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            settings,
            startup.store.clone(),
            startup.target(),
            PromptModeRegistry::built_in(),
            "code".to_string(),
            startup.context.clone(),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert_eq!(
            agent.initial_settings.model,
            "openai/o3-mini".parse().unwrap()
        );
        assert_eq!(
            agent.initial_session.settings().model,
            "openai/o3-mini".parse().unwrap()
        );
        assert_eq!(
            agent.initial_settings.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }

    #[test]
    fn miso_agent_stores_configured_prompt_modes() {
        let startup = Startup::new();
        let modes = PromptModeRegistry::with_configured(vec![
            crate::prompt::PromptMode::new("review", "Review", "review system").unwrap(),
        ]);

        let agent = startup.agent_with(startup.target(), modes, "review");

        assert!(agent.prompt_modes.get("review").is_some());
        assert_eq!(agent.initial_mode_id, "review");
    }

    #[test]
    fn miso_agent_takes_its_instruction_set_from_the_project_context() {
        let startup = Startup::with_launch(|root| {
            let nested = root.join("nested");
            std::fs::create_dir_all(&nested).unwrap();
            std::fs::write(nested.join("AGENTS.md"), "nested rules").unwrap();
            nested
        });

        let agent = startup.agent(startup.target());

        assert!(
            agent
                .project
                .instructions
                .rendered()
                .contains("nested rules")
        );
    }

    /// Runs the `read` tool of `agent` on `path` and returns its text.
    async fn read_through(agent: &MisoAgent, path: &str) -> String {
        let registry = crate::agent::loop_task::runtime_tools(
            agent.project.origin.workspace_root.clone(),
            agent.project.env.shell(),
            agent.project.env.clone(),
            &agent.tool_limits,
            agent.project.skills.clone(),
            &agent.read_roots,
            agent.shell_permissions.clone(),
        )
        .unwrap();
        let arguments = serde_json::json!({ "path": path });
        let tool = registry.lookup("read", &arguments, "code").unwrap();
        let (context, mut runtime) = crate::tool::ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        task.await.unwrap().unwrap().text
    }

    #[tokio::test]
    async fn miso_agent_tools_run_in_the_context_workspace_root() {
        let startup = Startup::with_launch(|root| {
            crate::project::test_git::git(root, &["init", "-q"]);
            root.join("nested")
        });
        let root = startup.launch.parent().unwrap().to_path_buf();
        std::fs::write(root.join("marker.txt"), "marker").unwrap();
        let agent = startup.agent(startup.target());

        assert_eq!(read_through(&agent, "marker.txt").await, "1: marker");
    }

    #[tokio::test]
    async fn a_resumed_session_runs_in_its_stored_root_not_the_launch_directory() {
        use crate::project::test_git::git;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        git(&a, &["init", "-q"]);
        std::fs::write(a.join("seed.txt"), "seed").unwrap();
        git(&a, &["add", "."]);
        git(&a, &["commit", "-q", "-m", "init"]);
        git(
            &a,
            &["worktree", "add", "-q", "-b", "other", b.to_str().unwrap()],
        );
        std::fs::write(a.join("only-in-a.txt"), "from a").unwrap();
        let created = resolve(&base, &a, StartupSessionMode::New);
        let (mut live, _view) = LiveSession::start(created.store, created.target).unwrap();
        live.update(|session| {
            let id = session
                .create_pending_user_turn(crate::agent::types::UserMessage::new("hi"))
                .unwrap();
            session.mark_user_turn_ready(id).unwrap();
            let selected = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&selected).unwrap();
        });
        live.flush().await;
        let id = live.session().id();

        let resumed = resolve(&base, &b, StartupSessionMode::Resume(id));
        let agent = MisoAgent::new(
            ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            CallSettings::default(),
            resumed.store,
            resumed.target,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            Arc::new(resumed.context),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
        )
        .unwrap();

        assert_eq!(agent.project.origin.workspace_root, a);
        assert_eq!(read_through(&agent, "only-in-a.txt").await, "1: from a");
    }
}
