use super::*;
use crate::prompt::{HELD_KEY_DWELL, test_support};
use miso_core::config::{ConfigState, FileHash, ProjectServerSummary, ServerTarget, TrustKey};
use miso_core::mcp_permissions::ServerName;
use miso_core::protocol::Action;
use miso_core::types::LiveChange;
use miso_ui_store::test_support::{ActionReceiver, LiveFixture, running_tool_turn};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tuirealm::event::{Key, KeyModifiers};

const ROOT: &str = "/work/proj";
const HOME: &str = "/home/me";

struct Rig {
    fixture: LiveFixture,
    prompt: ProjectServersPrompt,
    ui: Shared<UiStore>,
    rx: ActionReceiver,
    now: Arc<Mutex<Instant>>,
    height: u16,
}

fn server(
    name: &str,
    target: ServerTarget,
    variables: &[&str],
    entries: &[&str],
) -> ProjectServerSummary {
    let own = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
    ProjectServerSummary {
        name: ServerName::try_from(name.to_owned()).unwrap(),
        target,
        variables: own(variables),
        entries: own(entries),
    }
}

fn command(command: &str, args: &[&str]) -> ServerTarget {
    ServerTarget::Command {
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
    }
}

fn summary(servers: Vec<ProjectServerSummary>) -> ProjectServersSummary {
    ProjectServersSummary {
        hash: FileHash::of(b"{\"mcpServers\":{}}"),
        answer: None,
        servers,
    }
}

fn docs() -> ProjectServersSummary {
    summary(vec![server(
        "docs",
        ServerTarget::Url("https://example.com/mcp".into()),
        &[],
        &[],
    )])
}

struct Setup {
    root: &'static str,
    turns: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            root: ROOT,
            turns: false,
        }
    }
}

/// A prompt that has been drawn and takes an answer without a dwell.
fn rig(summary: ProjectServersSummary, setup: Setup) -> Rig {
    let mut rig = rig_with_dwell(summary, setup);
    rig.prompt.set_dwell(Duration::ZERO);
    rig
}

/// As the Runtime mounts it, with a clock the test moves.
fn rig_with_dwell(summary: ProjectServersSummary, setup: Setup) -> Rig {
    let (clock, now) = test_support::test_clock();
    let mut fixture = LiveFixture::new();
    if setup.turns {
        fixture.edit(|session| {
            session
                .turns_mut_for_test()
                .push(running_tool_turn(uuid::Uuid::new_v4()));
        });
    }
    let config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        BTreeMap::new(),
        Path::new("/cfg/miso.toml"),
    );
    fixture.live.change(|draft| {
        draft.live_mut().set_config(Arc::new(config));
        draft.live_mut().set_project_servers(Arc::new(summary));
    });
    let rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();
    let ui = Shared::<UiStore>::default();
    ui.borrow_mut().dispatch(UiAction::OpenProjectServers);
    let prompt = ProjectServersPrompt::new(
        Shared::new(store),
        ui.clone(),
        PathBuf::from(setup.root),
        Some(PathBuf::from(HOME)),
        clock,
    );
    let mut rig = Rig {
        prompt,
        fixture,
        ui,
        rx,
        now,
        height: 24,
    };
    rig.draw();
    rig
}

impl Rig {
    fn draw(&mut self) -> Vec<String> {
        let height = self.height;
        test_support::rows(80, height, |frame| {
            self.prompt.view(frame, frame.area());
        })
    }

    /// A key, then a frame so the panel is armed for the next Enter.
    fn tap(&mut self, code: Key) {
        self.prompt.on_key(&KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        });
        self.draw();
    }

    fn publish(&mut self, change: LiveChange) {
        self.fixture.live_change(change);
        let mut agent = self.prompt.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
    }

    /// The config the Session publishes after a failed save.
    fn save_error(&self, message: &str) -> LiveChange {
        let mut config = (*self
            .prompt
            .agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
            .unwrap())
        .clone();
        config.save_error = Some(Arc::new((SettingKey::ProjectTrust, message.into())));
        LiveChange::Config(Arc::new(config))
    }

    fn sent(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
    }

    fn is_open(&self) -> bool {
        self.ui
            .borrow()
            .select(miso_ui_store::ui::project_servers_open)
    }
}

fn shows(screen: &[String], text: &str) -> bool {
    test_support::shows(screen, text)
}

fn setting(answer: ServerAnswer, shown: &ProjectServersSummary) -> Action {
    Action::SetSetting(Setting::ProjectServers(
        TrustKey::new(Path::new(ROOT)).unwrap(),
        ProjectServerDecision {
            answer,
            hash: shown.hash,
        },
    ))
}

fn same(sent: &Action, expected: &Action) -> bool {
    format!("{sent:?}") == format!("{expected:?}")
}

#[test]
fn it_lists_each_server_with_what_it_runs_reads_and_sets_and_says_it_runs_unsandboxed() {
    let shown = summary(vec![
        server(
            "local",
            command("node", &["server.js", "two words", ""]),
            &["API_KEY"],
            &["TOKEN"],
        ),
        server(
            "docs",
            ServerTarget::Url("https://example.com/mcp".into()),
            &["HOST"],
            &["Authorization"],
        ),
    ]);
    let mut rig = rig(shown, Setup::default());
    let screen = rig.draw();
    for text in [
        "Start this folder's MCP servers?",
        ROOT,
        "run as you, outside the sandbox",
        r#"local: runs node server.js "two words" """#,
        "reads: API_KEY",
        "sets env: TOKEN",
        "docs: connects to https://example.com/mcp",
        "reads: HOST",
        "sets headers: Authorization",
        "1. Start servers",
        "2. Don't start",
        "in the next Session",
        "starts them now",
    ] {
        assert!(shows(&screen, text), "{text}: {screen:#?}");
    }
}

#[test]
fn repo_text_is_cleaned_and_cannot_draw_a_line_of_its_own() {
    let shown = summary(vec![server(
        "evil",
        command("run\u{1b}[31m\nsets env: FAKE", &["a\u{7}b"]),
        &[],
        &[],
    )]);
    let mut rig = rig(shown, Setup::default());
    let screen = rig.draw();
    assert!(
        !screen
            .iter()
            .any(|row| row.contains('\u{1b}') || row.contains('\u{7}'))
    );
    // The newline is shown as text, so the fake field is no row of its own.
    assert!(
        !screen.iter().any(|row| row
            .trim_start_matches([' ', '│'])
            .trim_start()
            .starts_with("sets env: FAKE")),
        "{screen:#?}"
    );
    assert!(
        shows(
            &screen,
            r#"evil: runs "run\u{1b}[31m\nsets env: FAKE" "a\u{7}b""#
        ),
        "{screen:#?}"
    );
}

#[test]
fn the_folder_is_on_one_line_with_what_is_hidden_in_its_name_as_escapes() {
    let setup = Setup {
        root: "/work/a\nb\u{1b}[31mc",
        ..Setup::default()
    };
    let screen = rig(docs(), setup).draw();
    assert!(
        shows(&screen, r#"│ "/work/a\nb\u{1b}[31mc""#),
        "{screen:#?}"
    );
}

#[test]
fn every_part_of_a_server_is_shown_and_none_can_be_read_as_another() {
    let long = format!("--exec={}", "0123456789".repeat(8));
    let shown = summary(vec![
        server(
            "local",
            command("node", &["srv.js", &long, "a\u{202e}b"]),
            &[],
            &["PATH"],
        ),
        server(
            "docs",
            ServerTarget::Url("https://\u{440}\u{430}ypal.com/mcp".into()),
            &[],
            &["Authorization"],
        ),
    ]);
    let mut rig = rig(shown, Setup::default());
    let screen = rig.draw();
    let body: Vec<_> = screen.iter().filter(|row| row.contains('│')).collect();
    assert_eq!(
        body,
        [
            "   │ Start this folder's MCP servers?",
            "   │ /work/proj",
            "   │ They run as you, outside the sandbox, with your full access. What follows",
            "   │ is from .mcp.json; the values of env and headers are not shown and can",
            "   │ change what runs.",
            "   │ local: runs node srv.js",
            r#"   │      "--exec=012345678901234567890123456789012345678901234567890123456789"#,
            r#"   │      01234567890123456789" "a\u{202e}b""#,
            "   │   sets env: PATH",
            r#"   │ docs: connects to "https://\u{440}\u{430}ypal.com/mcp""#,
            "   │   sets headers: Authorization",
            "   │ Start servers starts them now, or when the running turn ends.",
            "   │ A change to .mcp.json asks again. Esc saves nothing, so Miso asks again",
            "   │ in the next Session.",
        ]
    );
}

#[test]
fn it_says_that_esc_asks_again_only_while_that_is_true() {
    let says = |screen: &[String]| {
        ["ask again next Session", "Esc saves nothing"].map(|text| shows(screen, text))
    };
    let mut rig = rig(docs(), Setup::default());
    assert_eq!(says(&rig.draw()), [true, true]);

    rig.tap(Key::Enter);
    let saving = rig.draw();
    assert_eq!(says(&saving), [false, false], "{saving:#?}");
    assert!(shows(&saving, "A change to .mcp.json asks again."));
    assert!(shows(&saving, "Esc close"), "{saving:#?}");

    let error = rig.save_error("Disk full");
    rig.publish(error);
    assert_eq!(says(&rig.draw()), [true, true]);
}

#[test]
fn approving_saves_the_hash_shown_and_stays_until_the_answer_is_published() {
    let shown = docs();
    let mut rig = rig(shown.clone(), Setup::default());

    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert!(
        matches!(sent.as_slice(), [one] if same(one, &setting(ServerAnswer::Approved, &shown))),
        "{sent:?}"
    );
    assert!(rig.is_open(), "the step closes it once the answer shows");
    assert!(shows(&rig.draw(), "Saving"));
}

#[test]
fn declining_saves_the_hash_shown_and_stays_until_the_answer_is_published() {
    let shown = docs();
    let mut rig = rig(shown.clone(), Setup::default());

    rig.tap(Key::Down);
    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert!(
        matches!(sent.as_slice(), [one] if same(one, &setting(ServerAnswer::Declined, &shown))),
        "{sent:?}"
    );
    assert!(rig.is_open());
}

#[test]
fn escape_closes_without_saving() {
    let mut rig = rig(docs(), Setup::default());

    rig.tap(Key::Esc);

    assert!(rig.sent().is_empty());
    assert!(!rig.is_open());
}

#[test]
fn a_session_with_turns_says_the_same_and_promises_no_later_session() {
    let mut rig = rig(
        docs(),
        Setup {
            turns: true,
            ..Setup::default()
        },
    );
    let before = rig.draw();
    assert!(shows(&before, "when the running turn ends"), "{before:#?}");

    rig.tap(Key::Enter);

    assert_eq!(rig.sent().len(), 1);
    let screen = rig.draw();
    for text in ["Saving…", "now, or when the running turn ends"] {
        assert!(shows(&screen, text), "{text}: {screen:#?}");
    }
}

#[test]
fn a_failed_save_shows_its_error_and_an_older_one_does_not() {
    let mut rig = rig(docs(), Setup::default());
    let old = rig.save_error("old failure");
    rig.publish(old);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1);
    assert!(!shows(&rig.draw(), "old failure"));

    let new = rig.save_error("Disk full");
    rig.publish(new);

    assert!(shows(&rig.draw(), "Not saved: Disk full"));
    assert!(rig.is_open());
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1, "the answer can be sent again");
}

#[test]
fn a_failed_dont_start_save_shows_its_error_and_can_be_sent_again() {
    let shown = docs();
    let mut rig = rig(shown.clone(), Setup::default());
    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1);

    let error = rig.save_error("Disk full");
    rig.publish(error);

    assert!(shows(&rig.draw(), "Not saved: Disk full"));
    assert!(rig.is_open());
    rig.tap(Key::Enter);
    let sent = rig.sent();
    assert!(
        matches!(sent.as_slice(), [one] if same(one, &setting(ServerAnswer::Declined, &shown))),
        "{sent:?}"
    );
}

#[test]
fn a_shown_failure_stays_when_a_later_save_clears_the_configs_error() {
    let mut rig = rig(docs(), Setup::default());
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1);
    rig.publish(rig.save_error("Disk full"));
    assert!(shows(&rig.draw(), "Not saved: Disk full"));

    // Another Session saves, so the config this prompt reads no longer carries the error.
    let cleared = {
        let mut config = (*rig
            .prompt
            .agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
            .unwrap())
        .clone();
        config.save_error = None;
        LiveChange::Config(Arc::new(config))
    };
    rig.publish(cleared);

    let screen = rig.draw();
    assert!(shows(&screen, "Not saved: Disk full"), "{screen:#?}");
    assert!(!shows(&screen, "Saving"), "{screen:#?}");

    // The next answer clears the old failure until that save fails too.
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(!shows(&screen, "Not saved"), "{screen:#?}");
    assert!(shows(&screen, "Saving"), "{screen:#?}");
}

/// The Trust Prompt's decision shares the settings key, so its failure reaches this prompt too.
#[test]
fn a_failure_after_the_answer_was_saved_is_not_this_prompts() {
    let mut rig = rig(docs(), Setup::default());
    rig.tap(Key::Enter);
    let LiveChange::Config(failed) = rig.save_error("unrelated") else {
        unreachable!()
    };
    let mut config = (*failed).clone();
    let mut saved = (*config.saved).clone();
    saved.project_servers.insert(
        TrustKey::new(Path::new(ROOT)).unwrap(),
        ProjectServerDecision {
            answer: ServerAnswer::Approved,
            hash: docs().hash,
        },
    );
    config.saved = Arc::new(saved);
    rig.publish(LiveChange::Config(Arc::new(config)));

    let screen = rig.draw();
    assert!(!shows(&screen, "Not saved"), "{screen:#?}");
    assert!(shows(&screen, "Saving"), "{screen:#?}");
}

#[test]
fn many_servers_scroll_and_enter_waits_until_all_of_them_were_on_screen() {
    let servers = (0..30)
        .map(|n| server(&format!("s{n}"), command("run", &[]), &[], &[]))
        .collect();
    let mut rig = rig(summary(servers), Setup::default());
    rig.height = 12;
    let screen = rig.draw();
    assert!(shows(&screen, "2. Don't start"), "{screen:#?}");
    assert!(!shows(&screen, "s29: run"), "{screen:#?}");

    rig.tap(Key::Enter);
    assert!(rig.sent().is_empty(), "the list was not all seen");

    for _ in 0..10 {
        rig.prompt.panel.on_key(&KeyEvent {
            code: Key::Down,
            modifiers: KeyModifiers::CONTROL,
        });
        rig.draw();
    }
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1);
}

#[test]
fn drawing_twice_gives_the_same_frame_and_a_reopened_prompt_starts_afresh() {
    let mut rig = rig(
        docs(),
        Setup {
            turns: true,
            ..Setup::default()
        },
    );
    assert_eq!(rig.draw(), rig.draw());
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "Saving"));

    rig.ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
    rig.ui.borrow_mut().dispatch(UiAction::OpenProjectServers);

    assert!(!shows(&rig.draw(), "Saving"));
}

#[test]
fn an_enter_held_on_an_approval_in_front_never_starts_the_servers() {
    let mut rig = rig_with_dwell(docs(), Setup::default());
    test_support::advance(&rig.now, HELD_KEY_DWELL);
    // The approval takes the keys and the first Enter, and gives the keys back.
    rig.prompt.attr(Attribute::Focus, AttrValue::Flag(false));
    rig.prompt.attr(Attribute::Focus, AttrValue::Flag(true));
    rig.draw();

    for wait in test_support::held_key() {
        test_support::advance(&rig.now, wait);
        rig.tap(Key::Enter);
    }
    let sent = rig.sent();
    assert!(sent.is_empty(), "{sent:?}");

    test_support::advance(&rig.now, HELD_KEY_DWELL);
    rig.tap(Key::Enter);
    let sent = rig.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        format!("{:?}", sent[0]),
        format!("{:?}", setting(ServerAnswer::Approved, &docs()))
    );
}
