//! The daemon-build startup against a fake Daemon on a temp-dir socket: what the Client sends and
//! what the store it builds shows. No terminal is involved.

// review-decision: these tests read `ClientApp`'s private `ui.selection_metadata` and `ended` —
// what the banner draws and the end reason `ClientApp::run` prints sit behind a real terminal
// (`MisoUi::run`, stderr after the restore), and the in-process startup tests read the same
// metadata (src/app/tests.rs, also on main). Reconsider when a Runtime can draw a frame or
// `ClientApp::run` can end without a terminal.

use super::*;
use miso_client::Launcher;
use miso_client::test_build_id;
use miso_client::{
    Catalogs, HelloResult, Incoming, Opened, RpcError, ServerError, ServerMessage, ServerResult,
    Snapshot, Update,
};
use miso_core::config::{ProviderId, ProviderTable};
use miso_core::todo::{TodoItem, TodoStatus};
use miso_core::types::event::{SessionEvent, SessionField};
use miso_core::types::{LiveChange, Session};
use miso_ui_store::agent::{SubmissionSource, mode};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const PATIENCE: Duration = Duration::from_secs(5);

/// The fake Daemon is already listening, so nothing is started.
struct Never;

impl Launcher for Never {
    fn launch(&self) -> io::Result<()> {
        Err(io::Error::other("the fake daemon is always listening"))
    }
}

/// One connection to the fake Daemon, as its script sees it.
struct Conn {
    lines: BufReader<UnixStream>,
    stream: UnixStream,
    seen: Arc<Mutex<Vec<ClientMessage>>>,
    session: Session,
    catalogs: Catalogs,
}

impl Conn {
    fn read(&mut self) -> ClientMessage {
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        let message = ClientMessage::parse(&line).unwrap_or_else(|fault| panic!("{fault}: {line}"));
        self.seen.lock().unwrap().push(message.clone());
        message
    }

    fn send(&mut self, message: &ServerMessage) {
        writeln!(self.stream, "{}", serde_json::to_string(message).unwrap()).unwrap();
    }

    fn greet(&mut self) {
        self.greet_as(HelloResult::ours(test_build_id()));
    }

    /// Answers `hello` as a Daemon with these versions.
    fn greet_as(&mut self, daemon: HelloResult) {
        let hello = self.read();
        self.send(&ServerMessage::ok(hello.id, ServerResult::Hello(daemon)));
    }

    fn open(&mut self) {
        let open = self.read();
        self.send(&ServerMessage::ok(
            open.id,
            ServerResult::Opened(Opened {
                session_id: self.session.id(),
                origin: miso_session::test_origin(),
                catalogs: Box::new(self.catalogs.clone()),
            }),
        ));
    }

    fn attach(&mut self) {
        let attach = self.read();
        self.send(&ServerMessage::ok(
            attach.id,
            ServerResult::Snapshot(Box::new(Snapshot {
                seq: 0,
                session: self.session.clone(),
                live: Vec::new(),
                context_breakdown: None,
                children: Vec::new(),
                mcp: None,
                project_servers: None,
                sandbox: None,
                provider_pause: None,
            })),
        ));
    }

    /// Greets, opens and attaches: what a connection starts with.
    fn seat(&mut self) {
        self.greet();
        self.open();
        self.attach();
    }

    /// Keeps the connection open until the Client leaves.
    fn hold(&mut self) {
        let _ = self.lines.read_line(&mut String::new());
    }
}

/// A fake Daemon: `script` runs on its own thread for each connection, with the connection's index.
struct FakeDaemon {
    dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<ClientMessage>>>,
    session: Session,
}

impl FakeDaemon {
    fn start(script: impl Fn(usize, &mut Conn) + Send + Sync + 'static) -> Self {
        Self::serving(Catalogs::default(), script)
    }

    /// A fake Daemon that answers `open` with `catalogs`.
    fn serving(
        catalogs: Catalogs,
        script: impl Fn(usize, &mut Conn) + Send + Sync + 'static,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("daemon.sock")).unwrap();
        let fake = Self {
            dir,
            seen: Arc::default(),
            session: Session::default(),
        };
        let (seen, session) = (fake.seen.clone(), fake.session.clone());
        let catalogs = Arc::new(catalogs);
        let script = Arc::new(script);
        let connections = Arc::new(AtomicUsize::new(0));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let index = connections.fetch_add(1, Ordering::SeqCst);
                let (seen, session, script) = (seen.clone(), session.clone(), script.clone());
                let catalogs = (*catalogs).clone();
                thread::spawn(move || {
                    let mut conn = Conn {
                        lines: BufReader::new(stream.try_clone().unwrap()),
                        stream,
                        seen,
                        session,
                        catalogs,
                    };
                    script(index, &mut conn);
                });
            }
        });
        fake
    }

    fn target(&self) -> Target {
        Target {
            socket: self.dir.path().join("daemon.sock"),
            launcher: Arc::new(Never),
            patience: PATIENCE,
            version: test_build_id(),
        }
    }

    /// The calls the Client made, as `(method, params)` JSON.
    fn calls(&self) -> Vec<(String, serde_json::Value)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|message| {
                let wire = serde_json::to_value(message).unwrap();
                (
                    wire["method"].as_str().unwrap().to_owned(),
                    wire["params"].clone(),
                )
            })
            .collect()
    }
}

fn cwd() -> PathBuf {
    PathBuf::from("/work/project")
}

fn connect(daemon: &FakeDaemon, start: StartupSessionMode) -> io::Result<ClientApp> {
    connect_yolo(
        daemon,
        start,
        false,
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
}

fn connect_yolo(
    daemon: &FakeDaemon,
    start: StartupSessionMode,
    yolo: bool,
    providers: &ProviderTable,
    model_names: &ModelNames,
) -> io::Result<ClientApp> {
    connect_answering(daemon, start, yolo, providers, model_names, || false)
}

/// As `connect_yolo`, with `agree` answering the offer to restart a too-old Daemon.
fn connect_answering(
    daemon: &FakeDaemon,
    start: StartupSessionMode,
    yolo: bool,
    providers: &ProviderTable,
    model_names: &ModelNames,
    agree: impl Fn() -> bool,
) -> io::Result<ClientApp> {
    let config = Config {
        providers: providers.clone(),
        ..Config::default()
    };
    ClientApp::connect(
        daemon.target(),
        ClientInputs {
            theme: miso_core::config::ThemeName::Default,
            config: &config,
            model_names,
            start,
            options: LaunchOptions {
                yolo,
                verbosity: None,
            },
            cwd: cwd(),
            env: ClientEnv::from_vars([("MISO_CLIENT_MARK", "kept")]),
        },
        agree,
    )
}

#[test]
fn each_start_opens_with_its_open_start_the_clients_directory_and_environment() {
    let id = Uuid::new_v4();
    let starts = [
        (StartupSessionMode::New, serde_json::json!("New")),
        (StartupSessionMode::Continue, serde_json::json!("Continue")),
        (
            StartupSessionMode::Resume(id),
            serde_json::json!({ "Resume": { "id": id } }),
        ),
    ];
    for (start, wire) in starts {
        let daemon = FakeDaemon::start(|_, conn| {
            conn.seat();
            conn.hold();
        });

        let app = connect(&daemon, start).unwrap();

        let calls = daemon.calls();
        let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(methods, ["hello", "open", "attach"]);
        let open = &calls[1].1;
        assert_eq!(open["start"], wire);
        assert_eq!(open["cwd"], "/work/project");
        assert_eq!(open["env"]["MISO_CLIENT_MARK"], "kept");
        assert_eq!(
            calls[2].1["session_id"],
            serde_json::json!(daemon.session.id())
        );
        // The store follows the Session the Snapshot carries.
        assert_eq!(app.store.select(Session::id), Some(daemon.session.id()));
    }
}

#[test]
fn launch_verbosity_overrides_the_clients_config_for_this_ui_only() {
    use miso_core::view_state::Verbosity::{Normal, Quiet, Verbose};

    for (saved, flag, expected) in [
        (None, None, Normal),
        (Some(Quiet), None, Quiet),
        (Some(Verbose), Some(Quiet), Quiet),
        (Some(Quiet), Some(Verbose), Verbose),
    ] {
        let daemon = FakeDaemon::start(|_, conn| {
            conn.seat();
            conn.hold();
        });
        let mut config = Config::default();
        if let Some(level) = saved {
            config.verbosity = level;
        }
        let app = ClientApp::connect(
            daemon.target(),
            ClientInputs {
                theme: ThemeName::Default,
                config: &config,
                model_names: &ModelNames::default(),
                start: StartupSessionMode::New,
                options: LaunchOptions {
                    yolo: false,
                    verbosity: flag,
                },
                cwd: cwd(),
                env: ClientEnv::from_vars([("MISO_CLIENT_MARK", "kept")]),
            },
            || false,
        )
        .unwrap();
        // review-decision: The Client test checks launch precedence at the metadata handed to the UI. Drawing from ClientApp requires a real terminal. The UI harness tests the first frame separately. Revisit when ClientApp can draw headlessly.
        assert_eq!(app.ui.selection_metadata.verbosity, expected);
        assert_eq!(config.verbosity, saved.unwrap_or(Normal));
        assert_eq!(daemon.calls().len(), 3);
    }
}

#[test]
fn a_configured_provider_and_its_model_names_reach_the_selection_metadata() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.hold();
    });
    let raw: toml::Table = toml::from_str(
        "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\"]\n",
    )
    .unwrap();
    let providers = ProviderTable::parse(Some(&raw)).unwrap();
    let model_names = ModelNames::new(std::collections::BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]));

    let app = connect_yolo(
        &daemon,
        StartupSessionMode::New,
        false,
        &providers,
        &model_names,
    )
    .unwrap();

    let shown = &app.ui.selection_metadata;
    let definition = shown
        .provider_table
        .get(&ProviderId::new("cf").unwrap())
        .expect("the configured profile reached the UI");
    assert_eq!(
        definition.model_names(&shown.model_names),
        ["alpha", "zeta", "extra/b"]
    );
    let names: Vec<_> = shown
        .model_names
        .models("dev")
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(names, ["alpha", "zeta"]);
}

#[test]
fn the_banner_shows_the_opened_sessions_workspace_root_not_the_clients_directory() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.hold();
    });

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    assert_eq!(
        app.ui.selection_metadata.current_working_directory,
        miso_session::test_origin()
            .workspace_root()
            .display()
            .to_string()
    );
}

#[test]
fn the_banner_and_pickers_show_the_daemons_catalogs_for_the_session() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join(".agents/skills/review");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: Review code\n---\nBody",
    )
    .unwrap();
    let agents = root.path().join(".miso/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("auditor.md"),
        "---\ndescription: Audits\n---\nAudit it.",
    )
    .unwrap();
    let catalogs = Catalogs {
        agents: miso_core::definitions::AgentCatalog::load(
            &root.path().join("miso.toml"),
            root.path(),
            &miso_core::config::ProviderTable::built_in(),
        ),
        skills: miso_core::skills::SkillCatalog::discover(
            None,
            root.path(),
            None,
            &miso_core::config::ToolLimits::default(),
        ),
        modes: vec![miso_core::prompt::ModeCatalogEntry::new("audit", "Audit")],
        mode_diagnostics: vec![miso_core::prompt::PromptDiagnostic {
            path: "/daemon/prompts/broken.md".into(),
            message: "unreadable".into(),
        }],
        permissions: miso_core::shell_permissions::PermissionsOverview::new(
            &["cargo test *".to_owned()],
            "/daemon/miso.toml".into(),
            vec!["/daemon/data".into()],
        ),
        model: "openai/daemon-model".parse().unwrap(),
        sandbox: miso_client::SandboxStatus::On(miso_client::SandboxBackend::Seatbelt),
    };
    let daemon = FakeDaemon::serving(catalogs, |_, conn| {
        conn.seat();
        conn.hold();
    });

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    let shown = &app.ui.selection_metadata;
    assert!(shown.skills.get("review").is_some());
    assert_eq!(shown.modes[0].id, "audit");
    assert_eq!(shown.provider_profile, "openai");
    assert_eq!(shown.current_model, "openai/daemon-model");
    assert_eq!(
        shown.permissions.config_path,
        PathBuf::from("/daemon/miso.toml")
    );
    assert_eq!(shown.permissions.config.len(), 1);
    assert_eq!(
        shown.permissions.read_roots,
        [PathBuf::from("/daemon/data")]
    );
    assert!(app.ui.catalog.get("auditor").is_some());
    assert_eq!(
        shown.sandbox,
        miso_client::SandboxStatus::On(miso_client::SandboxBackend::Seatbelt)
    );
    assert_eq!(shown.load_warnings.len(), 1);
    assert_eq!(shown.load_warnings[0].kind, "Mode prompt");
    assert_eq!(
        shown.load_warnings[0].path,
        PathBuf::from("/daemon/prompts/broken.md")
    );
}

#[test]
fn an_update_sent_right_after_the_snapshot_reaches_the_store() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        let session_id = conn.session.id();
        conn.send(&ServerMessage::SessionUpdate {
            session_id,
            update: Update::Live {
                after_seq: 0,
                change: LiveChange::Mode("plan".into()),
            },
        });
        conn.hold();
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    let deadline = Instant::now() + PATIENCE;
    loop {
        app.store.drain_inbound();
        app.store.pin_root();
        if mode(&app.store, "code") == "plan" || Instant::now() > deadline {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(mode(&app.store, "code"), "plan");
}

#[test]
fn a_refused_open_fails_startup_with_the_reason() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.greet();
        let open = conn.read();
        conn.send(&ServerMessage::error(
            Some(open.id),
            RpcError::Server(ServerError::NotFound {
                message: "no such Session".into(),
            }),
        ));
        conn.hold();
    });

    let error = connect(&daemon, StartupSessionMode::Resume(Uuid::new_v4()))
        .err()
        .expect("the Daemon refused");

    assert!(error.to_string().contains("no such Session"), "{error}");
}

/// A Daemon of these versions, which seats the Client.
fn daemon_of(version: &'static str, min_supported: &'static str) -> FakeDaemon {
    FakeDaemon::start(move |_, conn| {
        conn.greet_as(HelloResult {
            version: version.parse().unwrap(),
            min_supported: min_supported.parse().unwrap(),
        });
        conn.open();
        conn.attach();
        conn.hold();
    })
}

#[test]
fn a_daemon_of_another_supported_version_is_served_and_the_store_shows_the_notice() {
    let daemon = daemon_of("99.0.0+newer", "0.1.0");

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    assert_eq!(
        app.store
            .select(|session| session.live().error().map(ToString::to_string)),
        Some(Some(
            "the daemon is from another miso (99.0.0+newer); /restart to update".into()
        ))
    );
}

#[test]
fn a_daemon_of_this_version_shows_no_notice() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.hold();
    });

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    assert_eq!(
        app.store
            .select(|session| session.live().error().map(ToString::to_string)),
        Some(None)
    );
}

#[test]
fn a_daemon_below_the_minimum_supported_fails_startup_with_the_reason() {
    let daemon = daemon_of("0.0.9+old", "0.0.1");

    let error = connect(&daemon, StartupSessionMode::New)
        .err()
        .expect("the daemon is too old");

    assert!(
        error
            .to_string()
            .contains("the daemon is too old for this miso"),
        "{error}"
    );
    let methods: Vec<_> = daemon
        .calls()
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(methods, ["hello"], "nothing was opened");
}

/// The connections of a too-old Daemon that is restarted when asked: one finds it too old, one
/// stops it, and `then` is what every later one meets.
fn too_old_until_stopped(then: impl Fn(&mut Conn) + Send + Sync + 'static) -> FakeDaemon {
    FakeDaemon::start(move |index, conn| {
        let too_old = HelloResult {
            version: "0.0.9+old".parse().unwrap(),
            min_supported: "0.0.1".parse().unwrap(),
        };
        match index {
            0 => {
                conn.greet_as(too_old);
                conn.hold();
            }
            1 => {
                conn.greet_as(too_old);
                let shutdown = conn.read();
                conn.send(&ServerMessage::ok(shutdown.id, ServerResult::Shutdown));
            }
            _ => then(conn),
        }
    })
}

/// Starts on `daemon`, answering the offer with yes, and counts the times it was asked.
fn connect_agreeing(daemon: &FakeDaemon) -> (io::Result<ClientApp>, usize) {
    let asked = AtomicUsize::new(0);
    let app = connect_answering(
        daemon,
        StartupSessionMode::New,
        false,
        &ProviderTable::built_in(),
        &ModelNames::default(),
        || {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        },
    );
    (app, asked.into_inner())
}

fn methods(daemon: &FakeDaemon) -> Vec<String> {
    daemon
        .calls()
        .into_iter()
        .map(|(method, _)| method)
        .collect()
}

#[test]
fn agreeing_restarts_a_too_old_daemon_and_opens_the_session() {
    let daemon = too_old_until_stopped(|conn| {
        conn.seat();
        conn.hold();
    });

    let (app, asked) = connect_agreeing(&daemon);

    let app = app.unwrap();
    assert_eq!(asked, 1);
    assert_eq!(
        methods(&daemon),
        ["hello", "hello", "shutdown", "hello", "open", "attach"]
    );
    assert_eq!(app.store.select(Session::id), Some(daemon.session.id()));
}

#[test]
fn a_daemon_still_too_old_after_the_restart_fails_without_asking_again() {
    let daemon = too_old_until_stopped(|conn| {
        conn.greet_as(HelloResult {
            version: "0.0.9+old".parse().unwrap(),
            min_supported: "0.0.1".parse().unwrap(),
        });
        conn.hold();
    });

    let (app, asked) = connect_agreeing(&daemon);

    let error = app.err().expect("still too old").to_string();
    assert!(
        error.contains("the daemon is too old for this miso"),
        "{error}"
    );
    assert_eq!(asked, 1);
    assert_eq!(methods(&daemon), ["hello", "hello", "shutdown", "hello"]);
}

#[test]
fn only_y_or_yes_agrees_to_a_restart() {
    for answer in ["y\n", "Y\n", "yes\n", "YES\r\n", " Yes "] {
        assert!(says_yes(answer), "{answer:?}");
    }
    for answer in ["", "\n", "n\n", "no", "ye", "yess", "y es"] {
        assert!(!says_yes(answer), "{answer:?}");
    }
}

#[test]
fn a_miso_below_the_daemons_minimum_fails_startup_with_the_reason() {
    let daemon = daemon_of("9.0.0", "9.0.0");

    let error = connect(&daemon, StartupSessionMode::New)
        .err()
        .expect("this miso is too old");

    assert!(
        error
            .to_string()
            .contains("this miso is too old for the running daemon; update miso"),
        "{error}"
    );
}

/// Gives `session` a user turn: a root with turns has a Session Log, so a reconnect resumes it.
fn with_a_turn(session: &mut Session) {
    session
        .turns_mut_for_test()
        .push(miso_core::types::Turn::User(
            miso_core::types::UserTurn::for_test(
                uuid::Uuid::new_v4(),
                chrono::Utc::now(),
                &["hi"],
                miso_core::types::UserTurnStatus::Done,
            ),
        ));
}

#[test]
fn a_daemon_that_goes_away_is_reconnected_once_and_its_resumed_session_shows() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first Daemon seats the Client on a Session with a turn (so it has a log) and is
        // then killed.
        0 => {
            with_a_turn(&mut conn.session);
            conn.seat();
        }
        // The next one has the Session back from its log, with what happened since.
        _ => {
            let later = SessionEvent::SessionSet(SessionField::Todos(
                [TodoItem {
                    content: "after the restart".into(),
                    status: TodoStatus::Todo,
                }]
                .into_iter()
                .collect(),
            ));
            conn.session = conn.session.fold(&later).unwrap();
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    let deadline = Instant::now() + PATIENCE;
    let shown = |app: &mut ClientApp| {
        app.store.drain_inbound();
        app.store.pin_root();
        app.store
            .select(|session| session.todos().len())
            .unwrap_or_default()
    };
    while shown(&mut app) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(shown(&mut app), 1, "the new Daemon's Session is shown");
    assert!(!app.store.is_closed());
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        methods,
        ["hello", "open", "attach", "hello", "open", "attach"]
    );
    assert_eq!(
        calls[4].1["start"],
        serde_json::json!({ "Resume": { "id": daemon.session.id() } }),
        "it resumes the Session it was on"
    );
    assert_eq!(app.ended.reason(), None);
}

#[test]
fn restart_shuts_the_daemon_down_then_connects_to_a_new_one_and_resumes_the_session() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first Daemon seats the Client, answers `shutdown` and exits.
        0 => {
            with_a_turn(&mut conn.session);
            conn.seat();
            let shutdown = conn.read();
            conn.send(&ServerMessage::ok(shutdown.id, ServerResult::Shutdown));
        }
        // The one started from this binary has the Session back, with what the old one left.
        _ => {
            let later = SessionEvent::SessionSet(SessionField::Todos(
                [TodoItem {
                    content: "after the restart".into(),
                    status: TodoStatus::Todo,
                }]
                .into_iter()
                .collect(),
            ));
            conn.session = conn.session.fold(&later).unwrap();
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    app.store.restart();

    let deadline = Instant::now() + PATIENCE;
    let shown = |app: &mut ClientApp| {
        app.store.drain_inbound();
        app.store.pin_root();
        app.store
            .select(|session| session.todos().len())
            .unwrap_or_default()
    };
    while shown(&mut app) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(shown(&mut app), 1, "the new Daemon's Session is shown");
    assert!(!app.store.is_closed());
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        methods,
        [
            "hello", "open", "attach", "shutdown", "hello", "open", "attach"
        ]
    );
    assert_eq!(
        calls[5].1["start"],
        serde_json::json!({ "Resume": { "id": daemon.session.id() } })
    );
    assert_eq!(app.ended.reason(), None);
}

#[test]
fn a_daemon_this_miso_is_too_old_for_after_a_drop_ends_the_store_and_says_why() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first connection seats the Client and then drops.
        0 => conn.seat(),
        _ => {
            conn.greet_as(HelloResult {
                version: "9.0.0".parse().unwrap(),
                min_supported: "9.0.0".parse().unwrap(),
            });
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    let deadline = Instant::now() + PATIENCE;
    while !app.store.is_closed() && Instant::now() < deadline {
        app.store.drain_inbound();
        thread::sleep(Duration::from_millis(5));
    }

    assert!(app.store.is_closed());
    assert_eq!(
        app.ended.reason().as_deref(),
        Some("this miso is too old for the running daemon; update miso")
    );
}

fn left_behind() -> ResumableSession {
    ResumableSession {
        id: Uuid::new_v4(),
        usage: Default::default(),
    }
}

#[test]
fn quitting_prints_the_exit_summary() {
    let session = left_behind();

    let header = vec![Line::from("header")];

    assert_eq!(
        exit_text(header.clone(), &session),
        miso_ui::exit_summary::lines(header, &session)
    );
}

fn shown_error(app: &ClientApp) -> Option<String> {
    app.store
        .select(|session| session.live().error().map(ToString::to_string))
        .flatten()
}

/// Drains the store until `done` holds or patience runs out.
fn drain_until(app: &mut ClientApp, done: impl Fn(&ClientApp) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(app) && Instant::now() < deadline {
        app.store.drain_inbound();
        app.store.pin_root();
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn yolo_sends_set_yolo_after_the_session_is_open() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.read();
        conn.hold();
    });

    let _app = connect_yolo(
        &daemon,
        StartupSessionMode::New,
        true,
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
    .unwrap();

    let deadline = Instant::now() + PATIENCE;
    while daemon.calls().len() < 4 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, ["hello", "open", "attach", "request"]);
    assert_eq!(calls[3].1["action"], serde_json::json!({ "SetYolo": true }));
}

#[test]
fn without_yolo_no_set_yolo_is_sent() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        // Reads a request if one is sent, so it would be seen.
        conn.read();
    });

    let mut app = connect_yolo(
        &daemon,
        StartupSessionMode::New,
        false,
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
    .unwrap();
    // A sentinel request: once it arrives, anything sent at connect would have arrived before it.
    assert!(app.store.set_mode("plan".into()));

    let deadline = Instant::now() + PATIENCE;
    while daemon.calls().len() < 4 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(methods, ["hello", "open", "attach", "request"]);
    assert_eq!(
        calls[3].1["action"],
        serde_json::json!({ "SetMode": "plan" })
    );
}

#[test]
fn a_daemon_that_refuses_set_yolo_shows_that_yolo_is_off() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        let request = conn.read();
        conn.send(&ServerMessage::error(
            Some(request.id),
            RpcError::Server(ServerError::NotLive),
        ));
        conn.hold();
    });
    let mut app = connect_yolo(
        &daemon,
        StartupSessionMode::New,
        true,
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
    .unwrap();

    drain_until(&mut app, |app| shown_error(app).is_some());

    assert_eq!(
        shown_error(&app).as_deref(),
        Some("yolo is off: the daemon refused it")
    );
}

#[test]
fn a_daemon_from_another_build_adds_that_yolo_may_be_off() {
    let daemon = daemon_of("99.0.0+newer", "0.1.0");

    let app = connect_yolo(
        &daemon,
        StartupSessionMode::New,
        true,
        &ProviderTable::built_in(),
        &ModelNames::default(),
    )
    .unwrap();

    assert_eq!(
        shown_error(&app).as_deref(),
        Some(
            "the daemon is from another miso (99.0.0+newer); /restart to update; \
             yolo may be off until then"
        )
    );
}

/// A Daemon that stops when the user asks it to (`miso stop`): it seats the Client, sends the
/// deliberate-stop notice and its connection ends. Nothing is listening afterwards, so a wake
/// cannot start one (the launcher refuses), as when a user stopped it for good.
#[test]
fn a_stopped_daemon_stays_disconnected_and_a_failed_wake_ends_nothing() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.send(&ServerMessage::DaemonStopped);
        // The connection ends here: the script returns and drops the stream.
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    drain_until(&mut app, |app| app.store.is_stopped());
    assert!(app.store.is_stopped(), "the stop notice reached the store");
    assert_eq!(app.ended.reason(), None);

    // The connection's EOF follows; it must not reconnect for a Daemon the user stopped.
    let calls_after_stop = daemon.calls().len();
    thread::sleep(Duration::from_millis(50));
    app.store.drain_inbound();
    assert!(app.store.is_stopped(), "the EOF did not reconnect");
    assert_eq!(
        daemon.calls().len(),
        calls_after_stop,
        "nothing was sent after the stop"
    );

    // A submission wakes no Daemon (the launcher refuses) and the app is left running, so the
    // draft can be sent again once one is listening.
    assert!(
        app.store
            .submit("hello".into(), SubmissionSource::Picker)
            .is_none()
    );
    assert!(app.store.is_stopped(), "the store stays stopped");
    assert_eq!(
        app.ended.reason(),
        None,
        "a failed wake leaves the app running"
    );
}
