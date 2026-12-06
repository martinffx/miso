use super::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::Action;
use crate::auth::SecretValue;
use crate::config::Setting;
use crate::project::{ClientEnv, UserPaths};
use crate::provider::openai::OpenAiProvider;
use std::path::Path;
use std::time::Duration;

/// A user directory holding the shared `miso.toml` and the Session Store, plus one directory per
/// Client to launch from.
struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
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
            launch,
            mode,
        )
        .unwrap()
    }

    fn host(&self, config: &Config) -> (Host, Arc<ActiveProvider>) {
        let provider = Arc::new(ActiveProvider::OpenAi(
            OpenAiProvider::for_api_key(SecretValue::from("sk-test")).unwrap(),
        ));
        let host = Host::new(HostInputs {
            config,
            prompt_modes: PromptModeRegistry::built_in(),
            auth_path: self.tmp.path().join("auth.json"),
            config_state: saved_as(config, &self.config_path()),
            provider: provider.clone(),
        });
        (host, provider)
    }
}

use crate::config::{SavedDefaults, ToolLimits};

/// A config state whose Saved Defaults hold `config`'s mode, limits, read roots and shell rules.
fn saved_as(config: &Config, path: &Path) -> ConfigState {
    let mut state = ConfigState::for_test(Default::default(), path);
    state.saved = Arc::new(SavedDefaults {
        mode: config.mode.clone(),
        tool_limits: config.tools.limits.clone(),
        read_roots: config.permissions.read_roots.clone(),
        shell_rules: config.permissions.shell.clone(),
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
    let (mut first_view, first_task) = first.spawn(first_rx);
    let (mut second_view, second_task) = second.spawn(second_rx);
    assert_eq!(theme(&second_view.observe()).as_deref(), Some("default"));

    first_tx
        .send(Command::request(
            first_id,
            Action::SetSetting(Setting::Theme("dracula".into())),
        ))
        .unwrap();

    for view in [&mut second_view, &mut first_view] {
        let seen = tokio::time::timeout(
            Duration::from_secs(5),
            view.wait_for(|session| theme(session).as_deref() == Some("dracula")),
        )
        .await
        .expect("the saved theme reaches every root");
        assert!(seen);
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
        let (view, task) = root.spawn(rx);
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
        let seen = tokio::time::timeout(
            Duration::from_secs(5),
            view.wait_for(|session| {
                session.live().config().is_some_and(|config| {
                    config.saved.theme == "dracula" && config.saved.log_level == "debug"
                })
            }),
        )
        .await
        .expect("both saves reach every root");
        assert!(seen);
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
    let (mut live, _view) =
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
