use super::*;
use crate::prompt::{HELD_KEY_DWELL, test_support};
use miso_client::SandboxBackend;
use miso_core::config::{ConfigState, SettingKey, TrustKey};
use miso_core::protocol::Action;
use miso_ui_store::test_support::{ActionReceiver, LiveFixture, running_tool_turn};
use miso_ui_store::ui::{trust_awaited, trust_open};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tuirealm::event::{Key, KeyModifiers};

const ROOT: &str = "/work/proj";
const HOME: &str = "/home/me";

struct Rig {
    _fixture: LiveFixture,
    prompt: TrustPrompt,
    ui: Shared<UiStore>,
    rx: ActionReceiver,
    now: Arc<Mutex<Instant>>,
    height: u16,
}

struct Setup {
    root: &'static str,
    sandbox: SandboxStatus,
    projects: Vec<(&'static str, DirectoryTrust)>,
    turns: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            root: ROOT,
            sandbox: SandboxStatus::On(SandboxBackend::Seatbelt),
            projects: Vec::new(),
            turns: false,
        }
    }
}

/// A prompt that has been drawn and takes an answer without a dwell.
fn rig(setup: Setup) -> Rig {
    let mut rig = rig_with_dwell(setup);
    rig.prompt.set_dwell(Duration::ZERO);
    rig
}

/// As the Runtime mounts it, with a clock the test moves.
fn rig_with_dwell(setup: Setup) -> Rig {
    let (clock, now) = test_support::test_clock();
    let mut fixture = LiveFixture::new();
    if setup.turns {
        fixture.edit(|session| {
            session
                .turns_mut_for_test()
                .push(running_tool_turn(uuid::Uuid::new_v4()));
        });
    }
    let mut config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        BTreeMap::new(),
        Path::new("/cfg/miso.toml"),
    );
    let mut saved = (*config.saved).clone();
    for (root, trust) in &setup.projects {
        saved
            .projects
            .insert(TrustKey::new(Path::new(root)).unwrap(), *trust);
    }
    config.saved = std::sync::Arc::new(saved);
    fixture
        .live
        .change(|draft| draft.live_mut().set_config(std::sync::Arc::new(config)));
    let rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();
    let ui = Shared::<UiStore>::default();
    ui.borrow_mut().dispatch(UiAction::OpenTrust);
    let prompt = TrustPrompt::new(
        Shared::new(store),
        ui.clone(),
        PathBuf::from(setup.root),
        Some(PathBuf::from(HOME)),
        &setup.sandbox,
        clock,
    );
    let mut rig = Rig {
        prompt,
        _fixture: fixture,
        ui,
        rx,
        now,
        height: 20,
    };
    rig.draw();
    rig
}

impl Rig {
    fn draw(&mut self) -> Vec<String> {
        test_support::rows(80, self.height, |frame| {
            self.prompt.view(frame, frame.area())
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

    /// The Session publishes a config whose last save failed for `key`.
    fn publish_save_error(&mut self, key: SettingKey, message: &str) {
        self.publish(|config| config.save_error = Some(Arc::new((key, message.into()))));
    }

    /// The Session publishes its config with `change` made to it.
    fn publish(&mut self, change: impl FnOnce(&mut ConfigState)) {
        let mut config = (*self
            .prompt
            .agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
            .unwrap())
        .clone();
        change(&mut config);
        self._fixture
            .live_change(miso_core::types::LiveChange::Config(Arc::new(config)));
        let mut agent = self.prompt.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
    }

    fn sent(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
    }
}

fn shows(screen: &[String], text: &str) -> bool {
    test_support::shows(screen, text)
}

fn setting(trust: DirectoryTrust) -> Action {
    Action::SetSetting(Setting::ProjectTrust(
        TrustKey::new(Path::new(ROOT)).unwrap(),
        trust,
    ))
}

#[test]
fn an_undecided_folder_asks_with_its_path_and_two_options() {
    let mut rig = rig(Setup::default());
    let screen = rig.draw();
    for text in [
        "Trust this folder?",
        ROOT,
        "1. Trust",
        "2. Don't trust",
        "whether sandboxed shell commands may write here",
        "applies from the next Session",
        "Any approved MCP servers in a .mcp.json here start or stop now",
    ] {
        assert!(shows(&screen, text), "{text}: {screen:#?}");
    }
    assert!(!shows(&screen, "No sandbox is active"), "{screen:#?}");
}

#[test]
fn enter_saves_trust_and_a_session_with_no_turns_waits_for_the_published_config() {
    let mut rig = rig(Setup::default());

    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [saved] if format!("{saved:?}") == format!("{:?}", setting(DirectoryTrust::Trusted))
        ),
        "no /clear before the save is published: {sent:?}"
    );
    let key = TrustKey::new(Path::new(ROOT)).unwrap();
    assert_eq!(
        rig.ui.borrow().select(trust_awaited),
        Some((key, DirectoryTrust::Trusted))
    );
}

#[test]
fn the_second_option_saves_untrusted() {
    let mut rig = rig(Setup::default());

    rig.tap(Key::Down);
    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert_eq!(
        format!("{:?}", sent[0]),
        format!("{:?}", setting(DirectoryTrust::Untrusted))
    );
}

#[test]
fn a_session_with_turns_keeps_going_and_says_the_change_applies_next_session() {
    let mut rig = rig(Setup {
        turns: true,
        ..Setup::default()
    });

    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(
        format!("{:?}", sent[0]),
        format!("{:?}", setting(DirectoryTrust::Trusted))
    );
    assert!(rig.ui.borrow().select(trust_open), "stays open");
    let screen = rig.draw();
    for text in ["Saved.", "applies from the next Session"] {
        assert!(shows(&screen, text), "{text}: {screen:#?}");
    }
    assert!(!shows(&screen, "Saved. "), "{screen:#?}");
}

#[test]
fn escape_closes_without_saving() {
    let mut rig = rig(Setup::default());

    rig.tap(Key::Esc);

    assert!(rig.sent().is_empty());
    assert!(!rig.ui.borrow().select(trust_open));
}

#[test]
fn a_decided_folder_shows_and_highlights_its_decision() {
    let mut rig = rig(Setup {
        projects: vec![(ROOT, DirectoryTrust::Untrusted)],
        ..Setup::default()
    });
    let screen = rig.draw();
    assert!(shows(&screen, "Currently: not trusted."), "{screen:#?}");

    rig.tap(Key::Enter);

    let sent = rig.sent();
    assert_eq!(
        format!("{:?}", sent[0]),
        format!("{:?}", setting(DirectoryTrust::Untrusted))
    );
}

#[test]
fn home_and_its_parents_get_an_explanation_and_no_options() {
    for root in [HOME, "/home", "/"] {
        let mut rig = rig(Setup {
            root,
            ..Setup::default()
        });
        let screen = rig.draw();
        assert!(shows(&screen, "never trusted"), "{root}: {screen:#?}");
        assert!(!shows(&screen, "Trust this folder?"), "{root}");
        assert!(!shows(&screen, "Don't trust"), "{root}");

        rig.tap(Key::Enter);
        assert!(rig.sent().is_empty(), "{root}: nothing to save");
        rig.tap(Key::Esc);
        assert!(!rig.ui.borrow().select(trust_open), "{root}");
    }
}

#[test]
fn home_without_a_sandbox_is_not_said_to_run_read_only() {
    let mut rig = rig(Setup {
        root: HOME,
        sandbox: SandboxStatus::Off,
        ..Setup::default()
    });
    let screen = rig.draw();
    assert!(shows(&screen, "never trusted"), "{screen:#?}");
    assert!(!shows(&screen, "read-only"), "{screen:#?}");
    assert!(shows(&screen, "No sandbox is active"), "{screen:#?}");
}

#[test]
fn without_an_active_sandbox_it_says_the_answer_has_no_effect_on_shell_commands_yet() {
    for sandbox in [
        SandboxStatus::Off,
        SandboxStatus::Unavailable("no bwrap".into()),
    ] {
        let mut rig = rig(Setup {
            sandbox,
            ..Setup::default()
        });
        let screen = rig.draw();
        assert!(
            shows(
                &screen,
                "No sandbox is active, so it has no effect on shell commands yet."
            ),
            "{screen:#?}"
        );
        assert!(shows(&screen, "Trust this folder?"), "{screen:#?}");
    }
}

#[test]
fn drawing_twice_gives_the_same_frame_and_a_closed_prompt_reopens_afresh() {
    let mut rig = rig(Setup {
        turns: true,
        ..Setup::default()
    });
    assert_eq!(rig.draw(), rig.draw());

    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "Saved."));
    rig.ui.borrow_mut().dispatch(UiAction::CloseTrust);
    rig.ui.borrow_mut().dispatch(UiAction::OpenTrust);

    assert!(!shows(&rig.draw(), "Saved."));
}

#[test]
fn it_asks_at_startup_only_for_an_undecided_folder_with_an_active_sandbox() {
    let key = TrustKey::new(Path::new(ROOT)).unwrap();
    let on = SandboxStatus::On(SandboxBackend::Seatbelt);
    let bwrap = SandboxStatus::On(SandboxBackend::Bubblewrap);
    let undecided = TrustStanding::Undecided(key.clone());
    let decided = TrustStanding::Decided(key, DirectoryTrust::Trusted);
    for (standing, sandbox, asks) in [
        (&undecided, &on, true),
        (&undecided, &bwrap, true),
        (&undecided, &SandboxStatus::Off, false),
        (&undecided, &SandboxStatus::Unavailable("x".into()), false),
        (&decided, &on, false),
        (&TrustStanding::Untrustable, &on, false),
    ] {
        assert_eq!(
            asks_at_startup(standing, sandbox),
            asks,
            "{standing:?} {sandbox:?}"
        );
    }
}

#[test]
fn a_failed_save_replaces_the_saved_line_in_a_session_with_turns() {
    let mut rig = rig(Setup {
        turns: true,
        ..Setup::default()
    });
    // An error from before the answer is not this save's.
    rig.publish_save_error(SettingKey::ProjectTrust, "old failure");
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "Saved."), "{screen:#?}");
    assert!(!shows(&screen, "old failure"), "{screen:#?}");

    rig.publish_save_error(SettingKey::Theme, "other key");
    assert!(!shows(&rig.draw(), "Not saved"));

    rig.publish_save_error(SettingKey::ProjectTrust, "Permission denied");
    let screen = rig.draw();
    assert!(
        shows(&screen, "Not saved: Permission denied"),
        "{screen:#?}"
    );
    assert!(!shows(&screen, "Saved."), "{screen:#?}");
}

#[test]
fn a_shown_failure_stays_when_a_later_save_clears_the_configs_error() {
    let mut rig = rig(Setup {
        turns: true,
        ..Setup::default()
    });
    rig.tap(Key::Enter);
    rig.publish_save_error(SettingKey::ProjectTrust, "Permission denied");
    assert!(shows(&rig.draw(), "Not saved: Permission denied"));

    // Another Session saves, so the config this prompt reads no longer carries the error.
    rig.publish(|config| config.save_error = None);

    let screen = rig.draw();
    assert!(
        shows(&screen, "Not saved: Permission denied"),
        "{screen:#?}"
    );
    assert!(!shows(&screen, "Saved."), "{screen:#?}");

    // The next answer clears the old failure until that save fails too.
    rig.publish_save_error(SettingKey::ProjectTrust, "older");
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(!shows(&screen, "Not saved"), "{screen:#?}");
    assert!(shows(&screen, "Saved."), "{screen:#?}");
}

/// The project servers decision shares the settings key, so its failure reaches this prompt too.
#[test]
fn a_failure_after_the_answer_was_saved_is_not_this_prompts() {
    let save_trust = |config: &mut ConfigState| {
        let mut saved = (*config.saved).clone();
        let key = TrustKey::new(Path::new(ROOT)).unwrap();
        saved.projects.insert(key, DirectoryTrust::Trusted);
        config.saved = Arc::new(saved);
    };
    let fail = |config: &mut ConfigState| {
        config.save_error = Some(Arc::new((SettingKey::ProjectTrust, "unrelated".into())));
    };
    for in_one_publish in [false, true] {
        let mut rig = rig(Setup {
            turns: true,
            ..Setup::default()
        });
        rig.tap(Key::Enter);
        if in_one_publish {
            rig.publish(|config| {
                save_trust(config);
                fail(config);
            });
        } else {
            rig.publish(save_trust);
            rig.draw();
            rig.publish(fail);
        }

        let screen = rig.draw();
        assert!(shows(&screen, "Saved."), "{screen:#?}");
        assert!(!shows(&screen, "Not saved"), "{screen:#?}");
    }
}

#[test]
fn a_failed_save_shows_while_a_session_with_no_turns_awaits_the_publish() {
    let mut rig = rig(Setup::default());
    rig.publish_save_error(SettingKey::ProjectTrust, "old failure");
    rig.tap(Key::Enter);
    assert!(!shows(&rig.draw(), "old failure"));

    rig.publish_save_error(SettingKey::ProjectTrust, "Disk full");
    assert!(shows(&rig.draw(), "Not saved: Disk full"));
}

#[test]
fn an_enter_held_on_an_approval_in_front_never_trusts_the_folder() {
    let mut rig = rig_with_dwell(Setup::default());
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
        format!("{:?}", setting(DirectoryTrust::Trusted))
    );
}

#[test]
fn a_published_answer_that_moves_the_cursor_takes_no_enter_meant_for_the_other_option() {
    let mut rig = rig(Setup::default());
    rig.tap(Key::Down);
    assert!(shows(&rig.draw(), "❯ 2. Don't trust"));

    // Another Client trusts the folder, so the cursor goes to "Trust" under a key on its way.
    rig.publish(|config| {
        let mut saved = (*config.saved).clone();
        let key = TrustKey::new(Path::new(ROOT)).unwrap();
        saved.projects.insert(key, DirectoryTrust::Trusted);
        config.saved = Arc::new(saved);
    });
    rig.tap(Key::Enter);
    let sent = rig.sent();
    assert!(sent.is_empty(), "{sent:?}");
    assert!(shows(&rig.draw(), "❯ 1. Trust"));

    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1, "shown again, it takes an answer");
}

#[test]
fn enter_waits_until_the_line_about_the_mcp_servers_was_on_screen() {
    let mut rig = rig(Setup::default());
    rig.height = 8;
    // Opened again, so nothing of it has been read.
    rig.ui.borrow_mut().dispatch(UiAction::CloseTrust);
    rig.ui.borrow_mut().dispatch(UiAction::OpenTrust);
    let screen = rig.draw();
    assert!(shows(&screen, "2. Don't trust"), "{screen:#?}");
    assert!(!shows(&screen, "MCP servers"), "{screen:#?}");

    rig.tap(Key::Enter);
    assert!(rig.sent().is_empty(), "the servers line was not seen");

    for _ in 0..6 {
        rig.prompt.on_key(&KeyEvent {
            code: Key::Down,
            modifiers: KeyModifiers::CONTROL,
        });
        rig.draw();
    }
    rig.tap(Key::Enter);
    assert_eq!(rig.sent().len(), 1);
}

#[test]
fn a_newline_in_the_folders_name_is_an_escape_and_lets_no_required_line_go_unseen() {
    let mut rig = rig(Setup {
        root: "/work/a\nb",
        ..Setup::default()
    });
    let screen = rig.draw();
    assert!(shows(&screen, r#"│ "/work/a\nb""#), "{screen:#?}");

    rig.height = 8;
    // Opened again, so nothing of it has been read.
    rig.ui.borrow_mut().dispatch(UiAction::CloseTrust);
    rig.ui.borrow_mut().dispatch(UiAction::OpenTrust);
    for _ in 0..6 {
        let screen = rig.draw();
        let last_line = shows(&screen, "running turn ends.");
        rig.tap(Key::Enter);
        assert_eq!(rig.sent().len(), usize::from(last_line), "{screen:#?}");
        if last_line {
            return;
        }
        rig.prompt.on_key(&KeyEvent {
            code: Key::Down,
            modifiers: KeyModifiers::CONTROL,
        });
    }
    panic!("the last required line was never drawn");
}
