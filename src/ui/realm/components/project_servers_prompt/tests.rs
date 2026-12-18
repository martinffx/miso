use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::protocol::Action;
use crate::agent::types::{LiveChange, McpServerState, McpState};
use crate::config::{ConfigState, FileHash, TrustKey};
use crate::ui::realm::components::prompt::{system_clock, test_support};
use crate::ui::store::test_support::{ActionReceiver, LiveFixture, running_tool_turn};
use crate::ui::store::ui::project_servers_awaited;
use std::collections::BTreeMap;
use std::path::Path;
use tuirealm::event::{Key, KeyModifiers};

const ROOT: &str = "/work/proj";
const HOME: &str = "/home/me";

struct Rig {
    fixture: LiveFixture,
    prompt: ProjectServersPrompt,
    ui: Shared<UiStore>,
    rx: ActionReceiver,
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

#[derive(Default)]
struct Setup {
    turns: bool,
    untrusted: bool,
}

fn rig(summary: ProjectServersSummary, setup: Setup) -> Rig {
    let mut fixture = LiveFixture::new();
    if setup.turns {
        fixture.edit(|session| {
            session
                .turns_mut_for_test()
                .push(running_tool_turn(uuid::Uuid::new_v4()));
        });
    }
    let mut config = ConfigState::for_test_on(
        crate::config::Config::on_openai().model,
        BTreeMap::new(),
        Path::new("/cfg/miso.toml"),
    );
    if setup.untrusted {
        let mut saved = (*config.saved).clone();
        saved.projects.insert(
            TrustKey::new(Path::new(ROOT)).unwrap(),
            DirectoryTrust::Untrusted,
        );
        config.saved = Arc::new(saved);
    }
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
        PathBuf::from(ROOT),
        Some(PathBuf::from(HOME)),
        system_clock(),
    )
    .without_dwell();
    let mut rig = Rig {
        prompt,
        fixture,
        ui,
        rx,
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
            .select(crate::ui::store::ui::project_servers_open)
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
        r#"local: node server.js "two words" """#,
        "reads: API_KEY",
        "sets env: TOKEN",
        "docs: https://example.com/mcp",
        "reads: HOST",
        "sets headers: Authorization",
        "1. Start servers",
        "2. Don't start",
        "in the next Session",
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
        shows(&screen, r#"evil: "run\\nsets env: FAKE" ab"#),
        "{screen:#?}"
    );
}

#[test]
fn approving_saves_the_hash_shown_and_with_no_turns_waits_for_the_published_config() {
    let shown = docs();
    let mut rig = rig(shown.clone(), Setup::default());

    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert!(
        matches!(sent.as_slice(), [one] if same(one, &setting(ServerAnswer::Approved, &shown))),
        "{sent:?}"
    );
    let key = TrustKey::new(Path::new(ROOT)).unwrap();
    let decision = ProjectServerDecision {
        answer: ServerAnswer::Approved,
        hash: shown.hash,
    };
    assert_eq!(
        rig.ui.borrow().select(project_servers_awaited),
        Some((key, decision))
    );
}

#[test]
fn declining_saves_and_closes_with_no_new_session() {
    let shown = docs();
    let mut rig = rig(shown.clone(), Setup::default());

    rig.tap(Key::Down);
    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert!(
        matches!(sent.as_slice(), [one] if same(one, &setting(ServerAnswer::Declined, &shown))),
        "{sent:?}"
    );
    assert!(!rig.is_open());
    assert_eq!(rig.ui.borrow().select(project_servers_awaited), None);
}

#[test]
fn escape_closes_without_saving() {
    let mut rig = rig(docs(), Setup::default());

    rig.tap(Key::Esc);

    assert!(rig.sent().is_empty());
    assert!(!rig.is_open());
}

#[test]
fn a_session_with_turns_keeps_going_and_says_the_servers_start_next_session() {
    let mut rig = rig(
        docs(),
        Setup {
            turns: true,
            ..Setup::default()
        },
    );

    rig.tap(Key::Enter);

    assert_eq!(rig.sent().len(), 1);
    assert!(rig.is_open());
    assert_eq!(rig.ui.borrow().select(project_servers_awaited), None);
    let screen = rig.draw();
    assert!(
        shows(&screen, "Saved. The servers start from the next Session"),
        "{screen:#?}"
    );
}

#[test]
fn an_answer_given_while_servers_connect_says_it_is_saved_and_a_new_session_follows() {
    let mut rig = rig(docs(), Setup::default());
    let connecting = McpState {
        servers: vec![McpServerState {
            name: ServerName::try_from("mine".to_owned()).unwrap(),
            status: McpStatus::Connecting,
        }],
        problems: Vec::new(),
    };
    rig.tap(Key::Enter);
    assert!(!shows(&rig.draw(), "A new Session will follow"));

    rig.publish(LiveChange::Mcp(Arc::new(connecting)));

    let screen = rig.draw();
    assert!(shows(&screen, "A new Session will follow"), "{screen:#?}");
}

#[test]
fn a_failed_save_shows_its_error_and_an_older_one_does_not() {
    let mut rig = rig(docs(), Setup::default());
    let old = rig.save_error("old failure");
    rig.publish(old);
    rig.tap(Key::Enter);
    assert!(!shows(&rig.draw(), "old failure"));

    let new = rig.save_error("Disk full");
    rig.publish(new);

    assert!(shows(&rig.draw(), "Not saved: Disk full"));
}

#[test]
fn after_a_dont_trust_answer_the_first_key_closes_it_without_saving() {
    let mut rig = rig(
        docs(),
        Setup {
            untrusted: true,
            ..Setup::default()
        },
    );

    rig.tap(Key::Enter);

    assert!(rig.sent().is_empty());
    assert!(!rig.is_open());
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
    assert!(shows(&rig.draw(), "Saved."));

    rig.ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
    rig.ui.borrow_mut().dispatch(UiAction::OpenProjectServers);

    assert!(!shows(&rig.draw(), "Saved."));
}
