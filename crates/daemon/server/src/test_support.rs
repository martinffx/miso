//! What the daemon's tests share: a scripted model behind a mock HTTP server, and a registry over
//! a temp user directory that serves it. Each test module adds only its own extras to `Fixture`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;
use uuid::Uuid;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

use super::host::{Host, HostInputs};
use super::sessions::{Attached, Serving, SessionRegistry};
use crate::factory::{ActiveProvider, ProviderPool};
use miso_client::{
    ClientCall, ClientMessage, HelloParams, HelloResult, ServerMessage, ServerResult,
    ShutdownParams,
};
use miso_core::config::{Config, ConfigState, EnvLock, SettingKey};
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::UserPaths;
use miso_core::prompt::PromptModeRegistry;
use miso_core::types::{Session, TurnStatus};
use miso_provider_http::OpenAiProvider;
use miso_provider_http::Paced;
use miso_provider_http::SecretValue;
use miso_session::Start;

/// `provider` as the Provider Pool holds it.
pub(super) fn active_openai(provider: OpenAiProvider) -> ActiveProvider {
    ActiveProvider::OpenAi(Paced::new(provider))
}

/// A gate the test opens to let the model answer. A closed gate holds the mock server's answer,
/// so what the test looks at stays in progress until it chooses to end it. A gate nobody opens
/// lets go after ten seconds, so a failed test ends instead of hanging.
#[derive(Clone)]
pub(super) struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub(super) fn closed() -> Self {
        Self(Arc::new((Mutex::new(false), Condvar::new())))
    }

    pub(super) fn opened() -> Self {
        let gate = Self::closed();
        gate.open();
        gate
    }

    pub(super) fn open(&self) {
        let (open, wake) = &*self.0;
        *open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        wake.notify_all();
    }

    /// Blocks the calling thread, which is the mock server's own and nothing else's.
    fn wait(&self) {
        let (open, wake) = &*self.0;
        let guard = open.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            wake.wait_timeout_while(guard, Duration::from_secs(10), |open| !*open)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

/// What the model answers, whenever it is asked.
pub(super) enum Script {
    /// A reply after `delay`, so a turn is still running while the test acts.
    Text { text: &'static str, delay: Duration },
    /// A reply that waits until the gate opens, so a turn is executing until the test lets it end.
    HeldTurn(Gate),
    /// A shell call that needs the user's approval.
    ShellCall,
    /// The first request asks to run a command that prints, then waits until a file named
    /// `release` exists in the Launch Directory; every later one answers "done".
    HeldShell,
    /// The first request spawns a child; every later one, the child's included, answers once the
    /// gate opens, so the child is running until the test lets it end.
    SpawnChild(Gate),
    /// The first request holds two `subagent` start calls; every later one answers once the gate
    /// opens, so the first child is still running when the second spawn is judged.
    SpawnTwo(Gate),
    /// The root's first request spawns a child; the child (the request whose tools lack
    /// `subagent`) answers after `child`; the root's next request answers "root answer" after
    /// `continuation`, and every later one after 300 ms. Every wait is the mock server's own
    /// delay, so nothing blocks and a test chooses where the child ends relative to the root.
    BackgroundChild {
        child: Duration,
        continuation: Duration,
    },
    /// The root's first request spawns a background child, its second is a shell call that
    /// needs approval, and every later one answers "root answer"; the child answers
    /// "child done" after `child`, so it can end while the root is parked on the approval.
    ParkedWithChild { child: Duration },
    /// One answer made of thousands of streamed chunks.
    Flood,
    /// Write a draft, request approval and answer the fresh task.
    Plan { fail_build: bool },
    /// The first request calls the MCP tool of this name with no arguments; every later one
    /// answers "done".
    McpCall(&'static str),
    /// The root's first request spawns a child. The child's first request calls the MCP tool of
    /// this name and its later ones answer "child done"; the root's later requests answer
    /// "root answer".
    McpFromChild(&'static str),
}

/// Whether `request` is a child's: a child's tools never include `subagent`.
fn is_child_request(request: &wiremock::Request) -> bool {
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
    !body["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "subagent"))
}

pub(super) fn instant(text: &'static str) -> Script {
    Script::Text {
        text,
        delay: Duration::ZERO,
    }
}

fn stream(events: Vec<serde_json::Value>) -> String {
    events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

fn function_call(id: &str, name: &str, arguments: serde_json::Value) -> Vec<serde_json::Value> {
    vec![
        json!({"type": "response.output_item.added", "item": {
            "type": "function_call", "id": id, "call_id": id, "name": name}}),
        json!({"type": "response.output_item.done", "item": {
            "type": "function_call", "id": id, "arguments": arguments.to_string()}}),
        json!({"type": "response.completed"}),
    ]
}

fn text(text: &str) -> Vec<serde_json::Value> {
    vec![
        json!({"type": "response.output_text.delta", "delta": text}),
        json!({"type": "response.completed"}),
    ]
}

pub(super) async fn model(script: Script) -> MockServer {
    let server = MockServer::start().await;
    let requests = AtomicUsize::new(0);
    let root_requests = AtomicUsize::new(0);
    let child_requests = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |request: &wiremock::Request| {
            let first = requests.fetch_add(1, Ordering::SeqCst) == 0;
            let (events, delay) = match &script {
                Script::Plan { fail_build } => {
                    let events = match root_requests.fetch_add(1, Ordering::SeqCst) {
                        0 => function_call("enter", "plan", json!({"action":"enter"})),
                        1 => function_call(
                            "draft",
                            "plan",
                            json!({"action":"write","topic":"demo","markdown":"first"}),
                        ),
                        2 => function_call("review", "plan", json!({"action":"request_approval"})),
                        3 if *fail_build => {
                            return ResponseTemplate::new(400).set_body_json(json!({
                                "error": {
                                    "message":"context too long",
                                    "type":"invalid_request_error",
                                    "code":"context_length_exceeded"
                                }
                            }));
                        }
                        _ => text("built"),
                    };
                    (events, Duration::ZERO)
                }
                Script::McpCall(tool) if first => {
                    (function_call("mcp", tool, json!({})), Duration::ZERO)
                }
                Script::McpCall(_) => (text("done"), Duration::ZERO),
                Script::McpFromChild(tool) if is_child_request(request) => {
                    match child_requests.fetch_add(1, Ordering::SeqCst) {
                        0 => (function_call("mcp", tool, json!({})), Duration::ZERO),
                        _ => (text("child done"), Duration::ZERO),
                    }
                }
                Script::McpFromChild(_) => match root_requests.fetch_add(1, Ordering::SeqCst) {
                    0 => (
                        function_call(
                            "spawn",
                            "subagent",
                            json!({"action": "start", "description": "look", "prompt": "look around"}),
                        ),
                        Duration::ZERO,
                    ),
                    _ => (text("root answer"), Duration::ZERO),
                },
                Script::BackgroundChild { child, .. } if is_child_request(request) => {
                    (text("child done"), *child)
                }
                Script::BackgroundChild { continuation, .. } => {
                    match root_requests.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            function_call(
                                "spawn",
                                "subagent",
                                json!({"action": "start", "description": "look", "prompt": "look around"}),
                            ),
                            Duration::ZERO,
                        ),
                        1 => (text("root answer"), *continuation),
                        _ => (text("root answer"), Duration::from_millis(300)),
                    }
                }
                Script::ParkedWithChild { child } if is_child_request(request) => {
                    (text("child done"), *child)
                }
                Script::ParkedWithChild { .. } => {
                    match root_requests.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            function_call(
                                "spawn",
                                "subagent",
                                json!({"action": "start", "description": "look", "prompt": "look around"}),
                            ),
                            Duration::ZERO,
                        ),
                        1 => (
                            function_call(
                                "call",
                                "shell",
                                json!({"command": "touch parked.txt", "timeout_ms": 5000}),
                            ),
                            Duration::ZERO,
                        ),
                        _ => (text("root answer"), Duration::ZERO),
                    }
                }
                Script::HeldShell if first => (
                    function_call(
                        "call",
                        "shell",
                        json!({
                            "command": "echo hi; until [ -e release ]; do sleep 0.05; done",
                            "timeout_ms": 20000,
                        }),
                    ),
                    Duration::ZERO,
                ),
                Script::HeldShell => (text("done"), Duration::ZERO),
                Script::SpawnChild(_) if first => (
                    function_call(
                        "spawn",
                        "subagent",
                        json!({"action": "start", "description": "look", "prompt": "look around"}),
                    ),
                    Duration::ZERO,
                ),
                Script::SpawnTwo(_) if first => (
                    ["one", "two"]
                        .into_iter()
                        .flat_map(|id| {
                            let mut call = function_call(
                                id,
                                "subagent",
                                json!({"action": "start", "description": id, "prompt": "look around"}),
                            );
                            call.pop();
                            call
                        })
                        .chain([json!({"type": "response.completed"})])
                        .collect(),
                    Duration::ZERO,
                ),
                Script::SpawnChild(gate) | Script::SpawnTwo(gate) => {
                    gate.wait();
                    (text("done"), Duration::ZERO)
                }
                Script::Flood => (
                    (0..3000)
                        .map(|_| json!({"type": "response.output_text.delta", "delta": "x"}))
                        .chain([json!({"type": "response.completed"})])
                        .collect(),
                    Duration::ZERO,
                ),
                Script::Text { text: said, delay } => (text(said), *delay),
                Script::HeldTurn(gate) => {
                    gate.wait();
                    (text("done"), Duration::ZERO)
                }
                Script::ShellCall => (
                    function_call(
                        "call",
                        "shell",
                        json!({"command": "touch parked.txt", "timeout_ms": 5000}),
                    ),
                    Duration::ZERO,
                ),
            };
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(stream(events))
                .set_delay(delay)
        })
        .mount(&server)
        .await;
    server
}

/// What a registry starts on: its config, and the provider its pool is seeded with (the
/// scripted OpenAI one when none), optional MCP servers and rules, and a change to the Saved
/// Defaults.
struct Launch {
    config: Config,
    seed: Option<ActiveProvider>,
    mcp: Option<McpSetup>,
    adjust: Option<SavedAdjust>,
}

impl Launch {
    fn on_openai() -> Self {
        Self {
            config: Config::on_openai(),
            seed: None,
            mcp: None,
            adjust: None,
        }
    }
}

/// The MCP part of a fixture's config: the TOML of the `[mcp]` table, in which `{dir}` is the
/// fixture's directory, and the `[permissions] mcp` rules.
pub(super) struct McpSetup {
    pub(super) toml: &'static str,
    pub(super) rules: &'static [&'static str],
}

/// A change to a fixture's Saved Defaults, given the directory its Workspace Roots are under.
type SavedAdjust = Box<dyn FnOnce(&std::path::Path, &mut miso_core::config::SavedDefaults)>;

/// A registry over a temp user directory, whose model is a `Script`.
pub(super) struct Fixture {
    pub(super) tmp: Arc<tempfile::TempDir>,
    pub(super) model: MockServer,
    pub(super) registry: SessionRegistry,
    /// A clone of the Host's providers, so a test can hold one up.
    pub(super) providers: ProviderPool,
}

impl Fixture {
    pub(super) async fn new(script: Script) -> Self {
        Self::with_env_locks(script, Default::default()).await
    }

    /// A registry whose config has these Env Locks in force.
    pub(super) async fn with_env_locks(
        script: Script,
        env_locks: BTreeMap<SettingKey, EnvLock>,
    ) -> Self {
        Self::build(
            script,
            env_locks,
            None,
            false,
            false,
            None,
            Launch::on_openai(),
        )
        .await
    }

    /// A registry whose config has the MCP servers and rules of `mcp`.
    pub(super) async fn with_mcp(script: Script, mcp: McpSetup) -> Self {
        Self::build(
            script,
            Default::default(),
            None,
            false,
            false,
            None,
            Launch {
                mcp: Some(mcp),
                ..Launch::on_openai()
            },
        )
        .await
    }

    /// Like `with_mcp`, with `adjust` run on the Saved Defaults. It gets the directory the
    /// fixture's Workspace Roots are under, canonical.
    pub(super) async fn with_mcp_saved(
        script: Script,
        mcp: McpSetup,
        adjust: impl FnOnce(&std::path::Path, &mut miso_core::config::SavedDefaults) + 'static,
    ) -> Self {
        Self::build(
            script,
            Default::default(),
            None,
            false,
            false,
            None,
            Launch {
                mcp: Some(mcp),
                adjust: Some(Box::new(adjust)),
                ..Launch::on_openai()
            },
        )
        .await
    }

    /// A registry whose Sandbox Mode is `mode` and which saves `trust` for the Workspace Root
    /// `root` (a path under the fixture's directory), if any: none saved is undecided.
    pub(super) async fn with_sandbox(
        script: Script,
        mode: miso_core::config::SandboxMode,
        root: &str,
        trust: Option<miso_core::config::DirectoryTrust>,
    ) -> Self {
        Self::build(
            script,
            Default::default(),
            None,
            false,
            false,
            Some((mode, root, trust)),
            Launch::on_openai(),
        )
        .await
    }

    /// A registry seeded with saved `decision_model`, `auto_approval`, and optional local
    /// OpenAI credentials in `auth.json` (never mutating process env).
    pub(super) async fn with_auto_approval(
        script: Script,
        decision_model: Option<&str>,
        auto_approval: bool,
        with_credentials: bool,
    ) -> Self {
        Self::build(
            script,
            Default::default(),
            decision_model.map(|model| model.parse().unwrap()),
            auto_approval,
            with_credentials,
            None,
            Launch::on_openai(),
        )
        .await
    }

    async fn build(
        script: Script,
        env_locks: BTreeMap<SettingKey, EnvLock>,
        decision_model: Option<miso_core::config::ModelId>,
        auto_approval: bool,
        with_credentials: bool,
        sandbox: Option<(
            miso_core::config::SandboxMode,
            &str,
            Option<miso_core::config::DirectoryTrust>,
        )>,
        start: Launch,
    ) -> Self {
        let Launch {
            config,
            seed,
            mcp,
            adjust,
        } = start;
        let tmp = Arc::new(tempfile::tempdir().unwrap());
        let model = model(script).await;
        let config_path = tmp.path().join("miso.toml");
        let auth_path = tmp.path().join("auth.json");
        if with_credentials {
            let mut auth = miso_provider_http::AuthStore::default();
            auth.insert(
                miso_core::config::OPENAI_OAUTH_PROVIDER,
                miso_provider_http::AuthRecord::OAuth {
                    access: SecretValue::from("access"),
                    refresh: SecretValue::from("refresh"),
                    expires: u64::MAX,
                    account_id: Some("acct-test".into()),
                },
            );
            auth.write_to(&auth_path).unwrap();
        }
        let mut config_state =
            ConfigState::for_test_on(config.model.clone(), env_locks, &config_path);
        config_state.saved = Arc::new(miso_core::config::SavedDefaults {
            decision_model,
            auto_approval,
            // These tests drive approvals and running tools, not the Sandbox.
            sandbox_mode: miso_core::config::SandboxMode::Off,
            // `git` can take longer than the default under a loaded test run.
            file_reference_git_timeout_ms: 30_000.try_into().unwrap(),
            ..(*config_state.saved).clone()
        });
        if let Some((mode, root, trust)) = sandbox {
            let key =
                miso_core::config::TrustKey::new(&tmp.path().canonicalize().unwrap().join(root))
                    .unwrap();
            config_state.saved = Arc::new(miso_core::config::SavedDefaults {
                sandbox_mode: mode,
                projects: trust.map(|trust| (key, trust)).into_iter().collect(),
                ..(*config_state.saved).clone()
            });
        }
        let provider = Arc::new(seed.unwrap_or_else(|| {
            active_openai(
                OpenAiProvider::for_api_key_at(SecretValue::from("sk-test"), model.uri()).unwrap(),
            )
        }));
        if let Some(adjust) = adjust {
            let mut saved = (*config_state.saved).clone();
            adjust(&tmp.path().canonicalize().unwrap(), &mut saved);
            config_state.saved = Arc::new(saved);
        }
        let mut config = config;
        if let Some(mcp) = mcp {
            let path = tmp.path().join("mcp-config.toml");
            let dir = tmp.path().display().to_string();
            std::fs::write(&path, mcp.toml.replace("{dir}", &dir)).unwrap();
            config.mcp = Config::load_from(&path, &miso_core::config::ModelNames::default())
                .unwrap()
                .mcp;
            config.permissions.mcp = mcp.rules.iter().map(|rule| (*rule).to_owned()).collect();
        }
        // Seeded with the mocked OpenAI; any other provider resolves from `auth_path`.
        let providers = ProviderPool::new(
            miso_core::config::ProviderId::new("openai").unwrap(),
            provider,
            auth_path.clone(),
            &config,
        );
        let host = Host::new(HostInputs {
            config: &config,
            prompt_modes: PromptModeRegistry::built_in(),
            providers: providers.clone(),
            auth_path,
            config_state,
            model_names: miso_core::config::ModelNames::default(),
            models: ModelCatalog::empty(),
            reload_log_filter: |_| {},
        })
        .keeping(&tmp);
        let registry = SessionRegistry::new(
            Serving::Daemon,
            host,
            tmp.path().join("state"),
            UserPaths {
                config_path,
                home: None,
            },
        );
        Self {
            tmp,
            model,
            registry,
            providers,
        }
    }

    /// A registry started on OpenRouter, whose `[openrouter] url` is `url` and whose auth store
    /// holds an OpenRouter key, so a Session on it calls `url`.
    pub(super) async fn on_openrouter_at(url: &str) -> Self {
        let config = Self::openrouter_config(url);
        let seed = ActiveProvider::OpenRouter(Paced::new(
            miso_provider_http::OpenRouterProvider::with_url_override(
                SecretValue::from("sk-or"),
                format!("{url}/responses"),
            )
            .unwrap(),
        ));
        let f = Self::build(
            instant("unused"),
            Default::default(),
            None,
            false,
            false,
            None,
            Launch {
                config,
                seed: Some(seed),
                mcp: None,
                adjust: None,
            },
        )
        .await;
        let mut auth = miso_provider_http::AuthStore::default();
        auth.insert(
            miso_core::config::OPENROUTER_PROVIDER,
            miso_provider_http::AuthRecord::ApiKey {
                key: SecretValue::from("sk-or"),
            },
        );
        auth.write_to(f.tmp.path().join("auth.json")).unwrap();
        f
    }

    /// The config `on_openrouter_at` starts on: the model is OpenRouter's and its url is `url`.
    pub(super) fn openrouter_config(url: &str) -> Config {
        let id =
            miso_core::config::ProviderId::new(miso_core::config::OPENROUTER_PROVIDER).unwrap();
        let mut providers = miso_core::config::ProviderTable::built_in();
        providers.override_built_in_url(id.clone(), url);
        Config {
            model: miso_core::config::ModelId::from_legacy(id, "z-ai/glm-5.3-flash"),
            providers,
            ..Config::default()
        }
    }

    /// What `/reload` would read if `miso.toml` held `config`.
    pub(super) fn reloaded(&self, config: Config) -> super::host::LoadedReload {
        let state = ConfigState::for_test_on(
            config.model.clone(),
            Default::default(),
            &self.tmp.path().join("miso.toml"),
        );
        super::host::LoadedReload {
            loaded: miso_core::config::LoadedConfig {
                config,
                saved: miso_core::config::SavedDefaults {
                    sandbox_mode: miso_core::config::SandboxMode::Off,
                    ..(*state.saved).clone()
                },
                env_locks: Default::default(),
                warnings: Vec::new(),
            },
            modes: PromptModeRegistry::built_in(),
            model_names: miso_core::config::ModelNames::default(),
        }
    }

    pub(super) fn launch(&self) -> PathBuf {
        let dir = self.tmp.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    pub(super) fn roots(&self) -> Vec<uuid::Uuid> {
        self.registry.live_roots()
    }

    /// Ends a test: waits until every root has let go of its Session Log, so the directory is not
    /// removed under a loop that is still closing.
    pub(super) async fn settle(self) {
        eventually("every root stops", || self.roots().is_empty()).await;
    }
}

/// The Session as the Client following the root sees it.
pub(super) async fn snapshot(attached: &Attached) -> Session {
    match attached.feed().attach(None).await.unwrap().start {
        Start::Snapshot { session, .. } => *session,
        Start::Events(_) => unreachable!("a feed attached with no seq starts from a snapshot"),
    }
}

/// Waits until the root's Session satisfies `pred`.
pub(super) async fn until_session(attached: &Attached, pred: impl Fn(&Session) -> bool) -> Session {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let session = snapshot(attached).await;
            if pred(&session) {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the root's Session reaches the state")
}

/// Whether the root follows or holds a Subagent whose Assignment is open.
pub(super) fn child_running(root: &Attached) -> bool {
    root.feed().children().sessions().iter().any(|child| {
        child
            .session
            .delegation()
            .is_some_and(|run| !run.is_settled())
    })
}

/// The Subagents whose results the root's turns hold, in the order they were delivered.
pub(super) fn delivered(session: &Session) -> Vec<Uuid> {
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            miso_core::types::Turn::DelegatedResult(result) => {
                Some(result.attribution().child_session_id)
            }
            _ => None,
        })
        .collect()
}

/// The root's first Subagent, as its feed shows it while the root follows it, else as its log
/// holds it.
pub(super) fn first_subagent(root: &Attached, session: &Session) -> Option<Session> {
    let followed = root.feed().children().sessions().into_iter().next();
    followed.map(|child| child.session).or_else(|| {
        let id = *delivered(session).first()?;
        Some(root.store().read_child(session.id(), id).ok()?.session)
    })
}

/// Waits until `pred` holds, polling.
pub(super) async fn eventually(what: &str, pred: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !pred() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// Moves `tokio`'s clock on by `by`, as a test's wait for a long timer. Needs the current-thread
/// runtime.
pub(super) async fn skip(by: Duration) {
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
    // What the timer started may wait for another thread.
    tokio::time::sleep(Duration::from_millis(5)).await;
}

/// Lets a root's TTL pass until its loop has dropped its history.
pub(super) async fn unload(attached: &Attached) {
    // By the wall clock: a `tokio` timeout would expire with the TTL.
    let started = std::time::Instant::now();
    loop {
        skip(miso_core::session_cache::TTL + Duration::from_secs(1)).await;
        // The drop takes real time. Skipping again at once would run the longer timers out too.
        for _ in 0..200 {
            if attached.feed().follow().is_none() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the history stays loaded"
        );
    }
}

/// How long a test waits for a Daemon on the other end of a socket to answer.
const ANSWER_DEADLINE: Duration = Duration::from_secs(10);

/// One Client's exchange with a Daemon over one connection, written and read as the wire's
/// messages. Nothing runs in the background: each call writes one request and reads its answer,
/// so a test shows the Daemon serving only by what it answers.
pub(super) struct Exchange {
    writer: miso_client::Writer<tokio::net::unix::OwnedWriteHalf>,
    reader: miso_client::Reader<tokio::net::unix::OwnedReadHalf, miso_client::ServerMessage>,
}

impl Exchange {
    pub(super) fn new(stream: tokio::net::UnixStream) -> Self {
        let (read, write) = stream.into_split();
        Self {
            writer: miso_client::Writer::new(write),
            reader: miso_client::Reader::new(read),
        }
    }

    /// Sends `call` as request `id` and reads the answer to it, the whole exchange within
    /// `ANSWER_DEADLINE`: a Daemon whose accept loop is dead fails the test instead of hanging it.
    pub(super) async fn call(&mut self, id: Uuid, call: miso_client::ClientCall) -> ServerResult {
        tokio::time::timeout(ANSWER_DEADLINE, async {
            let message = ClientMessage { id, call };
            self.writer.send(&message).await.unwrap();
            loop {
                let line = self
                    .reader
                    .next()
                    .await
                    .expect("the connection is readable")
                    .expect("the Daemon answers before it closes")
                    .expect("the answer parses");
                match line {
                    ServerMessage::Result {
                        id: answered,
                        result,
                    } if answered == id => return result,
                    ServerMessage::Error {
                        id: answered,
                        error,
                    } => panic!("the Daemon refused request {id} (answered {answered:?}): {error}"),
                    // A Session update, or another request's answer: not this one's.
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the Daemon answers request {id} within {ANSWER_DEADLINE:?}"))
    }

    /// Greets the Daemon, which answers only while it serves.
    pub(super) async fn hello(&mut self) -> HelloResult {
        let call = ClientCall::Hello(HelloParams::ours(miso_client::test_build_id()));
        match self.call(Uuid::new_v4(), call).await {
            ServerResult::Hello(daemon) => daemon,
            other => panic!("hello was answered with {other:?}"),
        }
    }

    /// The next message, or `None` when the Daemon closes the connection.
    pub(super) async fn next_message(&mut self) -> Option<ServerMessage> {
        let read = tokio::time::timeout(ANSWER_DEADLINE, self.reader.next())
            .await
            .expect("the Daemon answers, or closes, within the deadline");
        read.expect("the connection is readable")
            .map(|line| line.expect("the Daemon's line parses"))
    }

    /// Whether the Daemon has closed the connection: an ended stream, or a read that fails
    /// because the peer is gone.
    pub(super) async fn ended(&mut self, quiet: Duration) -> bool {
        let read = tokio::time::timeout(quiet, self.reader.next()).await;
        match read {
            Err(_) => false,
            Ok(Ok(None)) | Ok(Err(_)) => true,
            Ok(Ok(Some(_))) => false,
        }
    }

    /// Asks the Daemon to shut down, and reads the answer it gives before it goes.
    pub(super) async fn shut_down(&mut self) {
        let call = ClientCall::Shutdown(ShutdownParams::default());
        match self.call(Uuid::new_v4(), call).await {
            ServerResult::Shutdown => {}
            other => panic!("shutdown was answered with {other:?}"),
        }
    }

    /// Asks the Daemon to stop deliberately, and reads the answer it gives before it goes.
    pub(super) async fn stop_deliberately(&mut self) -> usize {
        let call = ClientCall::Shutdown(ShutdownParams { deliberate: true });
        match self.call(Uuid::new_v4(), call).await {
            ServerResult::Stopping { unfinished } => unfinished,
            other => panic!("a deliberate stop was answered with {other:?}"),
        }
    }
}

/// Connects to the Daemon socket in `dir`, waiting for it to accept. No request is sent: a test
/// that shows the Daemon serving does the `hello` itself.
pub(super) async fn dial(dir: &std::path::Path) -> Exchange {
    let path = dir.join(miso_client::SOCKET_FILE);
    eventually("the socket accepts", || {
        std::os::unix::net::UnixStream::connect(&path).is_ok()
    })
    .await;
    Exchange::new(tokio::net::UnixStream::connect(&path).await.unwrap())
}

/// Waits for a Daemon's run to end once it has been asked to stop.
pub(super) async fn stopped(
    daemon: tokio::task::JoinHandle<std::io::Result<crate::process::Stop>>,
) -> crate::process::Stop {
    tokio::time::timeout(ANSWER_DEADLINE, daemon)
        .await
        .expect("the daemon stops")
        .unwrap()
        .unwrap()
}

/// Whether an Assistant Turn finalized with `text` in its answer.
pub(super) fn answered(session: &Session, text: &str) -> bool {
    session.turns().iter().any(|turn| {
        turn.as_assistant().is_some_and(|assistant| {
            assistant.status() == TurnStatus::Finalized && assistant.response_text().contains(text)
        })
    })
}
