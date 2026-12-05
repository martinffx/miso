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
        crate::startup::resolve_startup(
            self.tmp.path().join("state"),
            &UserPaths {
                config_path: self.config_path(),
                home: None,
            },
            env,
            &ToolLimits::default(),
            launch,
            StartupSessionMode::New,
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
            config_state: ConfigState::for_test(Default::default(), &self.config_path()),
            provider: provider.clone(),
        });
        (host, provider)
    }
}

use crate::config::ToolLimits;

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
    assert_eq!(theme(&second.view.observe()).as_deref(), Some("default"));
    let (first_tx, first_rx) = tokio::sync::mpsc::unbounded_channel();
    let (second_tx, second_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mut first_view, first_task) = first.spawn(first_rx);
    let (mut second_view, second_task) = second.spawn(second_rx);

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
