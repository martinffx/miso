use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::live_session::attach::{Attachment, FeedHandle, Start};
use crate::agent::protocol::Action;
use crate::agent::replica::Replica;
use crate::agent::tools::sandbox::plan::Availability;
use crate::agent::tools::sandbox::policy::SandboxPolicy;
use crate::agent::types::Session;
use crate::auth::SecretValue;
use crate::config::Setting;
use crate::project::{ClientEnv, UserPaths};
use crate::provider::openai::OpenAiProvider;
use std::path::Path;
use std::time::Duration;

/// A Client of a root: a Replica folded from the root's Feed, which is all a Client sees of it.
struct Follower {
    updates: Attachment,
    replica: Replica,
}

impl Follower {
    /// Attaches to `root`'s Feed now, so nothing the loop publishes after this is missed.
    async fn attach(root: &Root) -> Self {
        Self::attach_feed(&root.live_session.feed_handle()).await
    }

    /// Attaches to `feed` now: a Client that joins a root that may already be running.
    async fn attach_feed(feed: &FeedHandle) -> Self {
        let updates = feed.attach(None).await.unwrap();
        let Start::Snapshot { seq, session } = &updates.start else {
            unreachable!("a Feed attached with no seq starts from a Snapshot");
        };
        let replica = Replica::new(*seq, (**session).clone());
        Self { updates, replica }
    }

    /// The Session folded from what the Feed has sent so far.
    fn session(&self) -> &Session {
        self.replica.session()
    }

    /// Waits until the folded Session satisfies `pred` and returns it. A Feed that ends or lags
    /// first fails the test.
    async fn session_until(&mut self, mut pred: impl FnMut(&Session) -> bool) -> Session {
        loop {
            if pred(self.replica.session()) {
                return self.replica.session().clone();
            }
            match self.updates.recv().await {
                Ok(Some(update)) => self.replica.apply(&update).expect("the update folds"),
                ended => panic!("the Feed ended or lagged before the expected Session: {ended:?}"),
            }
        }
    }
}

/// A user directory holding the shared `miso.toml` and the Session Store, plus one directory per
/// Client to launch from.
struct Fixture {
    tmp: Arc<tempfile::TempDir>,
}

impl Fixture {
    fn new() -> Self {
        let tmp = Arc::new(tempfile::tempdir().unwrap());
        Self { tmp }
    }

    fn config_path(&self) -> PathBuf {
        self.tmp.path().join("miso.toml")
    }

    /// A fresh launch directory named `name`.
    fn launch(&self, name: &str) -> PathBuf {
        let dir = self.tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn startup(&self, launch: &Path, env: ClientEnv) -> Startup {
        self.startup_as(launch, env, StartupSessionMode::New)
    }

    fn startup_as(&self, launch: &Path, env: ClientEnv, mode: StartupSessionMode) -> Startup {
        crate::startup::resolve_startup(
            self.tmp.path().join("state"),
            &UserPaths {
                config_path: self.config_path(),
                home: None,
            },
            env,
            &ToolLimits::default(),
            &crate::config::ProviderTable::built_in(),
            launch,
            mode,
        )
        .unwrap()
    }

    fn host(&self, config: &Config) -> (Host, Arc<ActiveProvider>) {
        self.host_trusting(config, Projects::new())
    }

    /// A host whose Saved Defaults hold the Directory Trust decisions `projects`.
    fn host_trusting(&self, config: &Config, projects: Projects) -> (Host, Arc<ActiveProvider>) {
        let provider = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        ));
        let host = Host::new(HostInputs {
            config,
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: self.tmp.path().join("auth.json"),
            config_state: saved_with(config, &self.config_path(), projects),
            providers: seeded(config, &provider),
            model_names: crate::config::ModelNames::default(),
            models: ModelCatalog::empty(),
        })
        .keeping(&self.tmp);
        (host, provider)
    }
}

/// A pool that already holds `provider` as the one `config` starts on.
fn seeded(config: &Config, provider: &Arc<ActiveProvider>) -> ProviderPool {
    ProviderPool::new(
        config.model.provider(),
        provider.clone(),
        "unused".into(),
        config,
    )
}

use crate::config::{DirectoryTrust, Projects, SandboxMode, SavedDefaults, ToolLimits, TrustKey};

/// A config state whose Saved Defaults hold `config`'s mode, limits, read roots and shell rules.
fn saved_as(config: &Config, path: &Path) -> ConfigState {
    saved_with(config, path, Projects::new())
}

fn saved_with(config: &Config, path: &Path, projects: Projects) -> ConfigState {
    let mut state = ConfigState::for_test(Default::default(), path);
    state.saved = Arc::new(SavedDefaults {
        mode: config.mode.clone(),
        tool_limits: config.tools.limits.clone(),
        read_roots: config.permissions.read_roots.clone(),
        shell_rules: config.permissions.shell.clone(),
        projects,
        ..(*state.saved).clone()
    });
    state
}

fn sh() -> ClientEnv {
    ClientEnv::from_vars([("SHELL", "/bin/sh")])
}

fn theme(session: &crate::agent::types::Session) -> Option<String> {
    session
        .live()
        .config()
        .map(|config| config.saved.theme.clone())
}

#[tokio::test]
async fn a_config_save_in_one_root_is_seen_by_another() {
    let f = Fixture::new();
    let (host, provider) = f.host(&Config::default());
    let first = host
        .start_root(
            f.startup(&f.launch("one"), sh()),
            CallSettings::default(),
            provider.clone(),
        )
        .unwrap();
    let second = host
        .start_root(
            f.startup(&f.launch("two"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();
    let first_id = first.live_session.session().id();
    let (first_tx, first_rx) = tokio::sync::mpsc::unbounded_channel();
    let (second_tx, second_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut first_view = Follower::attach(&first).await;
    let mut second_view = Follower::attach(&second).await;
    let first_task = first.spawn(first_rx);
    let second_task = second.spawn(second_rx);
    assert_eq!(theme(second_view.session()).as_deref(), Some("default"));

    first_tx
        .send(Command::request(
            first_id,
            Action::SetSetting(Setting::Theme("dracula".into())),
        ))
        .unwrap();

    for view in [&mut second_view, &mut first_view] {
        tokio::time::timeout(
            Duration::from_secs(5),
            view.session_until(|session| theme(session).as_deref() == Some("dracula")),
        )
        .await
        .expect("the saved theme reaches every root");
    }
    let on_disk = std::fs::read_to_string(f.config_path()).unwrap();
    assert!(on_disk.contains("dracula"), "{on_disk}");

    first_tx.send(Command::Shutdown).unwrap();
    second_tx.send(Command::Shutdown).unwrap();
    first_task.await.unwrap().unwrap();
    second_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn saves_from_two_roots_both_survive_in_the_shared_config() {
    let f = Fixture::new();
    let (host, provider) = f.host(&Config::default());
    let mut tasks = Vec::new();
    let mut views = Vec::new();
    let mut senders = Vec::new();
    for name in ["one", "two"] {
        let root = host
            .start_root(
                f.startup(&f.launch(name), sh()),
                CallSettings::default(),
                provider.clone(),
            )
            .unwrap();
        let id = root.live_session.session().id();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let view = Follower::attach(&root).await;
        let task = root.spawn(rx);
        senders.push((id, tx));
        views.push(view);
        tasks.push(task);
    }
    let settings = [
        Setting::Theme("dracula".into()),
        Setting::LogLevel("debug".into()),
    ];
    for ((id, tx), setting) in senders.iter().zip(settings) {
        tx.send(Command::request(*id, Action::SetSetting(setting)))
            .unwrap();
    }

    for view in &mut views {
        tokio::time::timeout(
            Duration::from_secs(5),
            view.session_until(|session| {
                session.live().config().is_some_and(|config| {
                    config.saved.theme == "dracula" && config.saved.log_level == "debug"
                })
            }),
        )
        .await
        .expect("both saves reach every root");
    }
    let on_disk = std::fs::read_to_string(f.config_path()).unwrap();
    assert!(
        on_disk.contains("dracula") && on_disk.contains("debug"),
        "{on_disk}"
    );

    for (_, tx) in &senders {
        tx.send(Command::Shutdown).unwrap();
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
}

#[test]
fn read_roots_expand_tilde_from_each_sessions_client_environment() {
    let f = Fixture::new();
    let home_a = f.launch("home-a");
    let home_b = f.launch("home-b");
    std::fs::create_dir(home_a.join("notes")).unwrap();
    std::fs::create_dir(home_b.join("notes")).unwrap();
    let config = Config {
        permissions: crate::config::PermissionsConfig {
            read_roots: vec!["~/notes".into()],
            ..Default::default()
        },
        ..Config::default()
    };
    let (host, provider) = f.host(&config);
    let client = |home: &Path| ClientEnv::from_vars([("HOME", home.as_os_str())]);

    let a = host
        .start_root(
            f.startup(&f.launch("a"), client(&home_a)),
            CallSettings::default(),
            provider.clone(),
        )
        .unwrap();
    let b = host
        .start_root(
            f.startup(&f.launch("b"), client(&home_b)),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    let paths = |root: &Root| {
        root.read_roots
            .iter()
            .map(|root| root.path().to_path_buf())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&a), [home_a.join("notes")]);
    assert_eq!(paths(&b), [home_b.join("notes")]);
}

/// Runs the `read` tool of `root` on `path` and returns its text.
async fn read_through(root: &Root, path: &str) -> String {
    let registry = root.tool_registry().unwrap();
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
async fn a_roots_tools_run_in_the_context_workspace_root() {
    let f = Fixture::new();
    let work = f.launch("work");
    crate::project::test_git::git(&work, &["init", "-q"]);
    std::fs::write(work.join("marker.txt"), "marker").unwrap();
    let (host, provider) = f.host(&Config::default());
    let root = host
        .start_root(
            f.startup(&f.launch("work/nested"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    assert_eq!(read_through(&root, "marker.txt").await, "1: marker");
}

#[tokio::test]
async fn a_resumed_session_runs_in_its_stored_root_not_the_launch_directory() {
    let f = Fixture::new();
    let (_repo, a, b) = crate::project::test_git::repo_with_worktree();
    std::fs::write(a.join("only-in-a.txt"), "from a").unwrap();
    let (created_store, created_target, _) =
        f.startup_as(&a, sh(), StartupSessionMode::New).into_parts();
    let mut live =
        crate::agent::live_session::LiveSession::start(created_store, created_target.session)
            .unwrap();
    live.change(|draft| crate::agent::live_session::add_turn(draft, "hi"));
    live.flush().await.unwrap();
    let id = live.session().id();
    drop(live);
    let (host, provider) = f.host(&Config::default());

    let root = host
        .start_root(
            f.startup_as(&b, sh(), StartupSessionMode::Resume(id)),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    assert_eq!(root.context.origin.workspace_root(), a);
    assert_eq!(read_through(&root, "only-in-a.txt").await, "1: from a");
}

#[tokio::test]
async fn a_roots_tools_take_the_configs_limits() {
    let f = Fixture::new();
    let work = f.launch("work");
    std::fs::write(work.join("two.txt"), "line one\nline two\n").unwrap();
    let mut config = Config::default();
    config.tools.limits.read_lines = std::num::NonZeroUsize::new(1).unwrap();
    let (host, provider) = f.host(&config);
    let root = host
        .start_root(f.startup(&work, sh()), CallSettings::default(), provider)
        .unwrap();

    let text = read_through(&root, "two.txt").await;

    assert!(text.contains("line one"), "{text}");
    assert!(!text.contains("line two"), "{text}");
}

#[tokio::test]
async fn a_root_handles_a_question_and_delivers_two_children_and_delivers_two_children() {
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
                .any(|tool| tool["name"] == "subagent");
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
                        "name":"subagent"
                    }}));
                    events.push(json!({"type":"response.output_item.done", "item":{
                        "type":"function_call", "id":id,
                        "arguments": json!({"action":"start", "description":format!("Child {number}"),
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
    let f = Fixture::new();
    let config = Config {
        model: crate::config::ModelId::from_legacy(
            crate::config::ProviderId::new("openai").unwrap(),
            "openai/gpt-6.1-sol",
        ),
        ..Config::default()
    };
    let provider = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key_at(SecretValue::from("test"), server.uri()).unwrap(),
    ));
    let host = Host::new(HostInputs {
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: f.tmp.path().join("auth.json"),
        config_state: saved_as(&config, &f.config_path()),
        providers: seeded(&config, &provider),
        model_names: crate::config::ModelNames::default(),
        models: ModelCatalog::empty(),
    })
    .keeping(&f.tmp);
    let agent = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::on_openai(),
            provider,
        )
        .unwrap();
    let root_id = agent.live_session.session().id();
    let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let view = Follower::attach(&agent).await;
    let feed = agent.live_session.feed_handle();
    let task = agent.spawn(command_rx);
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
    for name in ["subagent", "skill", "todo", "question"] {
        assert!(
            first_request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name),
            "a root must advertise {name}"
        );
    }
    // Everything a Client shows is read from the Session folded from the root's Feed.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut view = view;
        let mut delivered = false;
        let mut question_completed = false;
        view.session_until(|session| {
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
            delivered && question_completed
        }).await;
    }).await.expect("the root must finish both delegated assignments");
    // A Client that joins now is served both children, settled, nested in the root's live state.
    let late = Follower::attach_feed(&feed).await;
    assert_eq!(
        late.session()
            .live()
            .children()
            .iter()
            .filter(|(_, child)| child.delegation().is_some_and(|d| d.is_settled()))
            .count(),
        2
    );
    let mut child_requests = 0;
    while let Ok(request) = requests_rx.try_recv() {
        let names = request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        if !names.contains(&"subagent") {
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
    .expect("shutdown must join the runtime");
}

#[tokio::test]
async fn the_root_publishes_the_loaded_config_on_its_first_session() {
    let f = Fixture::new();
    let config = Config::default();
    let state = saved_as(&config, &f.config_path());
    let (host, provider) = f.host(&config);
    let agent = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    assert_eq!(
        **agent.live_session.session().live().config().unwrap(),
        state
    );
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let view = Follower::attach(&agent).await;
    let task = agent.spawn(command_rx);
    assert_eq!(**view.session().live().config().unwrap(), state);
    commands.send(Command::Shutdown).unwrap();
    task.await.unwrap().unwrap();
}

#[test]
fn saved_auto_approval_without_a_decision_model_starts_off_with_an_error() {
    let f = Fixture::new();
    let config = Config::default();
    let mut state = saved_as(&config, &f.config_path());
    state.saved = Arc::new(SavedDefaults {
        auto_approval: true,
        decision_model: None,
        ..(*state.saved).clone()
    });
    let provider = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
    ));
    let host = Host::new(HostInputs {
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: f.tmp.path().join("auth.json"),
        config_state: state,
        providers: seeded(&config, &provider),
        model_names: crate::config::ModelNames::default(),
        models: ModelCatalog::empty(),
    })
    .keeping(&f.tmp);

    let agent = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    let session = agent.live_session.session();
    assert!(!session.auto_approval());
    assert_eq!(
        session.live().error().map(|error| error.to_string()),
        Some("Config error: auto_approval disabled: set decision_model".to_owned())
    );
}

fn root_with_configured_decision_model(f: &Fixture, credential: &str) -> Root {
    let config: Config = toml::from_str(&format!(
        "model = \"cf/llama-1\"\ndecision_model = \"cf/llama-1\"\nauto_approval = true\n\n[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"{credential}\"\n"
    ))
    .unwrap();
    let mut state = saved_as(&config, &f.config_path());
    state.saved = Arc::new(SavedDefaults {
        auto_approval: true,
        decision_model: Some("cf/llama-1".parse().unwrap()),
        ..(*state.saved).clone()
    });
    let provider = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
    ));
    let host = Host::new(HostInputs {
        config: &config,
        prompt_modes: PromptModeRegistry::built_in(),
        auth_path: f.tmp.path().join("auth.json"),
        config_state: state,
        providers: seeded(&config, &provider),
        model_names: crate::config::ModelNames::default(),
        models: ModelCatalog::empty(),
    });
    host.start_root(
        f.startup(&f.launch("work"), sh()),
        CallSettings::default(),
        provider,
    )
    .unwrap()
}

#[test]
fn a_configured_decision_model_with_an_unset_variable_starts_without_auto_approval() {
    let f = Fixture::new();
    let variable = format!("MISO_TEST_UNSET_{}", uuid::Uuid::new_v4().simple());

    let root = root_with_configured_decision_model(&f, &variable);

    let session = root.live_session.session();
    assert!(!session.auto_approval());
    let error = session
        .live()
        .error()
        .map(|error| error.to_string())
        .expect("missing configured decision-model credentials emit an error");
    assert!(error.contains(&variable), "{error}");
}

#[test]
fn a_configured_decision_model_with_a_set_variable_starts_with_auto_approval() {
    let f = Fixture::new();

    let root = root_with_configured_decision_model(&f, "PATH");

    let session = root.live_session.session();
    assert!(session.auto_approval());
    assert!(session.live().error().is_none());
}

#[test]
fn a_nested_git_launch_scopes_tools_to_the_whole_worktree() {
    let f = Fixture::new();
    let root = f.launch("work");
    crate::project::test_git::git(&root, &["init", "-q"]);
    std::fs::write(root.join("sibling.txt"), "sibling").unwrap();
    let nested = f.launch("work/nested");
    let (host, provider) = f.host(&Config::default());
    let agent = host
        .start_root(f.startup(&nested, sh()), CallSettings::default(), provider)
        .unwrap();

    assert_eq!(agent.context.origin.workspace_root(), root);
    assert_eq!(agent.context.origin.launch_directory(), nested);
    let resolver =
        crate::tool::WorkspaceResolver::new(agent.context.origin.workspace_root()).unwrap();
    assert_eq!(
        resolver.resolve("sibling.txt").unwrap().execution_path(),
        root.join("sibling.txt")
    );
    assert_eq!(
        resolver.resolve("new.txt").unwrap().execution_path(),
        root.join("new.txt")
    );
    let outside = f.tmp.path().join("outside.txt");
    assert!(matches!(
        resolver.resolve(outside),
        Err(crate::tool::ToolFailure::OutsideWorkspace)
    ));
}

#[test]
fn a_root_uses_the_configured_call_settings() {
    let f = Fixture::new();
    let settings = CallSettings {
        model: "openai/o3-mini".parse().unwrap(),
        reasoning_effort: Some(crate::agent::types::Effort::High),
    };
    let (host, provider) = f.host(&Config::default());

    let agent = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            settings.clone(),
            provider,
        )
        .unwrap();

    assert_eq!(agent.live_session.session().settings(), &settings);
}

#[tokio::test]
async fn a_root_starts_in_the_configured_mode() {
    let f = Fixture::new();
    let config = Config {
        mode: "review".to_string(),
        ..Config::default()
    };
    let provider = Arc::new(ActiveProvider::OpenAi(
        OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
    ));
    let host = Host::new(HostInputs {
        config: &config,
        prompt_modes: PromptModeRegistry::with_configured(vec![
            crate::prompt::PromptMode::new("review", "Review", "review system").unwrap(),
        ]),
        auth_path: f.tmp.path().join("auth.json"),
        config_state: saved_as(&config, &f.config_path()),
        providers: seeded(&config, &provider),
        model_names: crate::config::ModelNames::default(),
        models: ModelCatalog::empty(),
    })
    .keeping(&f.tmp);
    let agent = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut view = Follower::attach(&agent).await;
    let task = agent.spawn(command_rx);

    tokio::time::timeout(
        Duration::from_secs(5),
        view.session_until(|session| session.live().mode() == "review"),
    )
    .await
    .expect("the root publishes its mode");

    commands.send(Command::Shutdown).unwrap();
    task.await.unwrap().unwrap();
}

/// Starts a root of a host saved with `mode`, as a Client's open does before it reads catalogs.
fn root_with_sandbox(f: &Fixture, mode: SandboxMode) -> (Host, Root) {
    let (host, provider) = f.host(&Config::default());
    let mut saved = (*host.config_state().saved).clone();
    saved.sandbox_mode = mode;
    let key = crate::config::SettingKey::SandboxMode;
    host.config_owner.save(key, |_, _| Ok(saved));
    let root = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();
    (host, root)
}

#[test]
fn catalogs_report_the_sandbox_the_saved_mode_asks_for() {
    let f = Fixture::new();
    let status_for = |mode: SandboxMode| {
        let (host, root) = root_with_sandbox(&f, mode);
        host.catalogs(&root.context, &root.shell_sandbox).sandbox
    };

    assert_eq!(status_for(SandboxMode::Off), SandboxStatus::Off);
    // Whether a backend works depends on the machine; either way the Client is told.
    for mode in [SandboxMode::On, SandboxMode::Prompt] {
        assert_ne!(status_for(mode), SandboxStatus::Off);
    }
}

#[test]
fn catalogs_carry_the_config_mcp_rules_for_the_permissions_panel() {
    let f = Fixture::new();
    let config = Config {
        permissions: crate::config::PermissionsConfig {
            mcp: vec!["docs/*".to_owned(), "not a rule".to_owned()],
            ..Default::default()
        },
        ..Config::default()
    };
    let (host, provider) = f.host(&config);
    let root = host
        .start_root(
            f.startup(&f.launch("work"), sh()),
            CallSettings::default(),
            provider,
        )
        .unwrap();

    let overview = host
        .catalogs(&root.context, &root.shell_sandbox)
        .permissions;

    let rules: Vec<_> = overview
        .config_mcp
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        rules,
        ["docs/*"],
        "an invalid rule is skipped, as the Agent skips it"
    );
}

#[test]
fn a_roots_shell_tool_advertises_unsandboxed_only_while_a_sandbox_is_active() {
    let f = Fixture::new();
    let advertises = |mode: SandboxMode| {
        let (_host, root) = root_with_sandbox(&f, mode);
        let registry = root.tool_registry().unwrap();
        let shell = registry.definitions().find(|d| d.name == "shell").unwrap();
        shell.parameters["properties"]["unsandboxed"].is_object()
    };

    assert!(!advertises(SandboxMode::Off));
    // Whether a backend works depends on the machine.
    let works = !matches!(probe::availability(), Availability::Unavailable(_));
    assert_eq!(advertises(SandboxMode::On), works);
}

fn active(mode: SandboxMode, backend: Backend) -> ShellSandbox {
    let policy = || Ok(SandboxPolicy::for_test("/work", &["/work"], &[], &[], None));
    ShellSandbox::new(mode, Availability::Available(backend), policy).unwrap()
}

#[test]
fn the_status_names_the_backend_and_mode_while_a_sandbox_is_active() {
    assert_eq!(
        sandbox_status(&active(SandboxMode::On, Backend::Seatbelt)),
        SandboxStatus::On(SandboxBackend::Seatbelt)
    );
    let bwrap = Backend::Bubblewrap("/usr/bin/bwrap".into());
    assert_eq!(
        sandbox_status(&active(SandboxMode::Prompt, bwrap)),
        SandboxStatus::Prompt(SandboxBackend::Bubblewrap)
    );
}

#[test]
fn the_status_carries_why_no_backend_works() {
    assert_eq!(
        sandbox_status(&ShellSandbox::Unavailable("no bwrap".into())),
        SandboxStatus::Unavailable("no bwrap".into())
    );
}

#[test]
fn the_status_of_an_off_sandbox_is_off() {
    assert_eq!(sandbox_status(&ShellSandbox::Off), SandboxStatus::Off);
}

/// What the root's Shell Tool tells the model, when a Sandbox is active for `launch`.
fn shell_description(f: &Fixture, launch: &Path, env: ClientEnv, projects: Projects) -> String {
    let (host, provider) = f.host_trusting(&Config::default(), projects);
    let root = host
        .start_root(f.startup(launch, env), CallSettings::default(), provider)
        .unwrap();
    let registry = root.tool_registry().unwrap();
    let shell = registry.definitions().find(|d| d.name == "shell").unwrap();
    shell.description.clone()
}

fn trust_key(path: &Path) -> TrustKey {
    TrustKey::new(path).unwrap()
}

const UNTRUSTED_TEXT: &str = "this folder is untrusted";
const TRUSTED_TEXT: &str = "write only in the workspace";

/// Whether a backend works here; without one no description mentions a Sandbox.
fn has_backend() -> bool {
    !matches!(probe::availability(), Availability::Unavailable(_))
}

#[test]
fn a_root_with_no_saved_decision_gets_a_read_only_sandbox() {
    if !has_backend() {
        return;
    }
    let f = Fixture::new();
    let text = shell_description(&f, &f.launch("work"), sh(), Projects::new());
    assert!(text.contains(UNTRUSTED_TEXT), "{text}");
    assert!(!text.contains(TRUSTED_TEXT), "{text}");
}

#[test]
fn a_trusted_root_gets_the_workspace_write_sandbox() {
    if !has_backend() {
        return;
    }
    let f = Fixture::new();
    let launch = f.launch("work");
    let projects = Projects::from([(trust_key(&launch), DirectoryTrust::Trusted)]);
    let text = shell_description(&f, &launch, sh(), projects);
    assert!(text.contains(TRUSTED_TEXT), "{text}");
    assert!(!text.contains(UNTRUSTED_TEXT), "{text}");
}

#[test]
fn an_untrusted_decision_gets_the_read_only_sandbox() {
    if !has_backend() {
        return;
    }
    let f = Fixture::new();
    let launch = f.launch("work");
    let projects = Projects::from([(trust_key(&launch), DirectoryTrust::Untrusted)]);
    let text = shell_description(&f, &launch, sh(), projects);
    assert!(text.contains(UNTRUSTED_TEXT), "{text}");
}

#[test]
fn a_hand_edited_trusted_for_home_stays_untrusted() {
    if !has_backend() {
        return;
    }
    let f = Fixture::new();
    let home = f.launch("work");
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh"), ("HOME", home.to_str().unwrap())]);
    let projects = Projects::from([(trust_key(&home), DirectoryTrust::Trusted)]);
    let text = shell_description(&f, &home, env, projects);
    assert!(text.contains(UNTRUSTED_TEXT), "{text}");
}

#[test]
fn a_trusted_child_of_home_is_trusted() {
    if !has_backend() {
        return;
    }
    let f = Fixture::new();
    let home = f.tmp.path().canonicalize().unwrap();
    let child = f.launch("work");
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh"), ("HOME", home.to_str().unwrap())]);
    let projects = Projects::from([(trust_key(&child), DirectoryTrust::Trusted)]);
    let text = shell_description(&f, &child, env, projects);
    assert!(text.contains(TRUSTED_TEXT), "{text}");
}

mod claude_agent;
