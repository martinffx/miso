use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::{Action, Command};
use crate::auth::SecretValue;
use crate::project::{ClientEnv, UserPaths};
use crate::provider::openai::OpenAiProvider;
use std::num::NonZeroUsize;
use std::path::Path;

/// A launch directory whose New `Startup` the tests resolve.
struct Launched {
    _tmp: tempfile::TempDir,
    launch: PathBuf,
}

fn resolve(user_dir: &Path, launch: &Path, mode: StartupSessionMode) -> Startup {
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

fn config_state() -> ConfigState {
    ConfigState::for_test(Default::default(), Path::new("/unused/miso.toml"))
}

#[test]
fn miso_agent_publishes_the_loaded_config_on_the_first_root_session() {
    let launched = Launched::new();
    let state = config_state();
    let agent = launched.agent();

    assert_eq!(
        **agent.live_session.session().live().config().unwrap(),
        state
    );
    assert_eq!(**agent.view.observe().live().config().unwrap(), state);
}

impl Launched {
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
        Self { _tmp: tmp, launch }
    }

    fn startup(&self) -> Startup {
        resolve(self._tmp.path(), &self.launch, StartupSessionMode::New)
    }

    fn agent(&self) -> MisoAgent {
        self.agent_with(PromptModeRegistry::built_in(), "code")
    }

    fn agent_with(&self, modes: PromptModeRegistry, mode_id: &str) -> MisoAgent {
        MisoAgent::new(
            ActiveProvider::OpenAi(
                OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
            ),
            CallSettings::default(),
            self.startup(),
            modes,
            mode_id.to_string(),
            ToolLimits::default(),
            ShellRules::default(),
            Vec::new(),
            crate::config::OPENAI_API_KEY_PROVIDER.into(),
            PathBuf::from("/unused/auth.json"),
            4,
            config_state(),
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
    let startup = Launched::new();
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
        startup: startup.startup(),
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: PathBuf::from("/unused/auth.json"),
        config_path: PathBuf::from("/unused/miso.toml"),
        config_state: config_state(),
    })
    .unwrap();
    let root_id = app.agent.live_session.session().id();
    let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (view, task) = app.agent.spawn(command_rx);
    command_tx
        .send(Command::request(
            root_id,
            Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "Delegate two assignments and continue".into(),
            },
        ))
        .unwrap();
    let first_request = tokio::time::timeout(std::time::Duration::from_secs(5), requests_rx.recv())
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
                command_tx.send(Command::request(root_id, Action::QuestionResponse(crate::agent::protocol::QuestionResponse {
                    id: crate::agent::protocol::QuestionId { session_id: root_id, tool_item_id },
                    reply: crate::agent::question::QuestionReply::Declined {},
                }))).unwrap();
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
    let startup = Launched::with_launch(|root| {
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
        startup: startup.startup(),
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: PathBuf::from("/unused/auth.json"),
        config_path: PathBuf::from("/unused/miso.toml"),
        config_state: config_state(),
    })
    .unwrap();

    assert_eq!(app.agent.context.origin.workspace_root(), root);
    assert_eq!(app.agent.context.origin.launch_directory(), startup.launch);
    assert_eq!(
        app.ui.selection_metadata.current_working_directory,
        root.display().to_string()
    );
    let resolver =
        crate::tool::WorkspaceResolver::new(app.agent.context.origin.workspace_root()).unwrap();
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
    let provider =
        ActiveProvider::OpenAi(OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap());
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

    let startup = Launched::new();
    let app = MisoApp::new(MisoAppInputs {
        theme: crate::ui::theme::default_theme(),
        provider,
        initial_settings: CallSettings::with_model(
            "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
        ),
        startup: startup.startup(),
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: PathBuf::from("/unused/auth.json"),
        config_path: PathBuf::from("/unused/miso.toml"),
        config_state: config_state(),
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
    assert_eq!(app.agent.context.env.shell(), PathBuf::from("/bin/sh"));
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
    let provider =
        ActiveProvider::OpenAi(OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap());
    let config = Config {
        model: crate::config::ModelId::from_legacy(
            crate::config::ProviderKind::OpenRouter,
            "moonshotai/kimi-k2.6",
        ),
        theme: "catppuccin".to_string(),
        ..Config::default()
    };

    let startup = Launched::new();
    let app = MisoApp::new(MisoAppInputs {
        theme: crate::ui::theme::default_theme(),
        provider,
        initial_settings: CallSettings::with_model(
            "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
        ),
        startup: startup.startup(),
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: PathBuf::from("/unused/auth.json"),
        config_path: PathBuf::from("/unused/miso.toml"),
        config_state: config_state(),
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
    let startup = Launched::new();
    let settings = CallSettings {
        model: "openai/o3-mini".parse().unwrap(),
        reasoning_effort: Some(crate::agent::types::Effort::High),
    };

    let agent = MisoAgent::new(
        ActiveProvider::OpenAi(OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap()),
        settings,
        startup.startup(),
        PromptModeRegistry::built_in(),
        "code".to_string(),
        ToolLimits::default(),
        ShellRules::default(),
        Vec::new(),
        crate::config::OPENAI_API_KEY_PROVIDER.into(),
        PathBuf::from("/unused/auth.json"),
        4,
        config_state(),
    )
    .unwrap();

    assert_eq!(
        agent.initial_settings.model,
        "openai/o3-mini".parse().unwrap()
    );
    assert_eq!(
        agent.live_session.session().settings().model,
        "openai/o3-mini".parse().unwrap()
    );
    assert_eq!(
        agent.initial_settings.reasoning_effort,
        Some(crate::agent::types::Effort::High)
    );
}

#[test]
fn miso_agent_stores_configured_prompt_modes() {
    let startup = Launched::new();
    let modes = PromptModeRegistry::with_configured(vec![
        crate::prompt::PromptMode::new("review", "Review", "review system").unwrap(),
    ]);

    let agent = startup.agent_with(modes, "review");

    assert!(agent.prompt_modes.get("review").is_some());
    assert_eq!(agent.initial_mode_id, "review");
}

/// Runs the `read` tool of `agent` on `path` and returns its text.
async fn read_through(agent: &MisoAgent, path: &str) -> String {
    let registry = agent.tool_registry().unwrap();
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
    let startup = Launched::with_launch(|root| {
        crate::project::test_git::git(root, &["init", "-q"]);
        root.join("nested")
    });
    let root = startup.launch.parent().unwrap().to_path_buf();
    std::fs::write(root.join("marker.txt"), "marker").unwrap();
    let agent = startup.agent();

    assert_eq!(read_through(&agent, "marker.txt").await, "1: marker");
}

#[tokio::test]
async fn a_resumed_session_runs_in_its_stored_root_not_the_launch_directory() {
    let (tmp, a, b) = crate::project::test_git::repo_with_worktree();
    let base = tmp.path().canonicalize().unwrap();
    std::fs::write(a.join("only-in-a.txt"), "from a").unwrap();
    let (created_store, created_target, _) =
        resolve(&base, &a, StartupSessionMode::New).into_parts();
    let (mut live, _view) = LiveSession::start(created_store, created_target.session).unwrap();
    live.change(|draft| crate::agent::live_session::add_turn(draft, "hi"));
    live.flush().await.unwrap();
    let id = live.session().id();
    drop(live);

    let resumed = resolve(&base, &b, StartupSessionMode::Resume(id));
    let agent = MisoAgent::new(
        ActiveProvider::OpenAi(OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap()),
        CallSettings::default(),
        resumed,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        ToolLimits::default(),
        ShellRules::default(),
        Vec::new(),
        crate::config::OPENAI_API_KEY_PROVIDER.into(),
        PathBuf::from("/unused/auth.json"),
        4,
        config_state(),
    )
    .unwrap();

    assert_eq!(agent.context.origin.workspace_root(), a);
    assert_eq!(read_through(&agent, "only-in-a.txt").await, "1: from a");
}
