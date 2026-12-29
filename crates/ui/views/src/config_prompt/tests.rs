use super::*;
use crate::prompt::test_support;
use miso_core::config::{EnvLock, ModelNames, ProviderTable, SandboxMode};
use miso_core::credentials::CredentialStatus;
use miso_core::protocol::Action;
use miso_ui_store::test_support::LiveFixture;
use miso_ui_store::ui::{UiAction, config_open};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tuirealm::event::KeyModifiers;

mod cursor;
mod verbosity;

pub(super) struct Rig {
    pub(super) fixture: LiveFixture,
    pub(super) prompt: ConfigPrompt,
    pub(super) ui: Shared<UiStore>,
    rx: miso_ui_store::test_support::ActionReceiver,
    now: Arc<Mutex<Instant>>,
}

pub(super) const ROOT: &str = "/work/proj";

pub(super) fn state(mutate: impl FnOnce(&mut ConfigState)) -> ConfigState {
    let mut state = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        BTreeMap::new(),
        Path::new("/cfg/miso.toml"),
    );
    // These tests pin 4 as the saved limit, not the default, which has since grown.
    saved(&mut state, |saved| {
        saved.max_concurrent_agents = NonZeroUsize::new(4).unwrap();
    });
    mutate(&mut state);
    state
}

fn saved(state: &mut ConfigState, mutate: impl FnOnce(&mut miso_core::config::SavedDefaults)) {
    let mut saved = (*state.saved).clone();
    mutate(&mut saved);
    state.saved = Arc::new(saved);
}

/// The model names the Config Prompt lists from in these tests: `anthropic/claude-opus-5.5` is
/// the fourth openrouter model alphabetically.
fn model_names() -> ModelNames {
    ModelNames::new(BTreeMap::from([
        ("openai".to_string(), vec!["gpt-6.2-sol".to_string()]),
        (
            "openrouter".to_string(),
            vec![
                "anthropic/claude-opus-5.5".to_string(),
                "0-a".to_string(),
                "1-b".to_string(),
                "2-c".to_string(),
            ],
        ),
    ]))
}

fn providers() -> Vec<ProviderStatus> {
    vec![
        ProviderStatus {
            kind: ProviderId::new("openai").unwrap(),
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderStatus {
            kind: ProviderId::new("openrouter").unwrap(),
            status: CredentialStatus::Missing {
                hint: "set OPENROUTER_API_KEY".into(),
            },
            current: false,
        },
    ]
}

pub(super) fn rig(config: Option<ConfigState>) -> Rig {
    rig_with(config, None)
}

/// As `rig`, with `keymap` in the UI Store before the prompt is built.
fn rig_with(config: Option<ConfigState>, keymap: Option<Arc<miso_core::keymap::Keymap>>) -> Rig {
    let mut fixture = LiveFixture::new();
    if let Some(config) = config {
        fixture
            .live
            .change(|draft| draft.live_mut().set_config(Arc::new(config)));
    }
    let rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();
    let ui = Shared::<UiStore>::default();
    if let Some(keymap) = keymap {
        ui.borrow_mut().dispatch(UiAction::Keymap(keymap));
    }
    ui.borrow_mut().dispatch(UiAction::ProviderModels {
        provider_table: ProviderTable::built_in(),
        model_names: model_names(),
    });
    ui.borrow_mut()
        .dispatch(UiAction::OpenConfig(providers(), None));
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock = now.clone();
    let mut rig = Rig {
        now,
        prompt: ConfigPrompt::new(
            Shared::new(store),
            ui.clone(),
            vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            (ROOT.into(), Some("/home/me".into())),
            Arc::new(move || *clock.lock().unwrap()),
        ),
        fixture,
        ui,
        rx,
    };
    rig.draw();
    rig
}

impl Rig {
    pub(super) fn draw(&mut self) -> Vec<String> {
        test_support::rows(80, 40, |frame| self.prompt.view(frame, frame.area()))
    }

    /// A key from a user who has had time to read the frame, then the next frame.
    pub(super) fn tap(&mut self, code: Key) {
        self.wait(Duration::from_secs(1));
        self.press(code);
    }

    pub(super) fn wait(&mut self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }

    /// A key that follows the last one at once, then the next frame.
    pub(crate) fn press(&mut self, code: Key) {
        self.prompt.on_key(&KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        });
        self.draw();
    }

    fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.tap(Key::Char(ch));
        }
    }

    pub(super) fn actions(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.rx.try_recv().ok()).collect()
    }

    /// The Daemon publishes `config` and the prompt takes the frame.
    pub(super) fn publish(&mut self, config: ConfigState) {
        self.fixture
            .live_change(miso_core::types::LiveChange::Config(Arc::new(config)));
        let mut agent = self.prompt.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
    }

    pub(super) fn sent(&mut self) -> Vec<Setting> {
        self.actions()
            .into_iter()
            .map(|action| match action {
                Action::SetSetting(setting) => setting,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }
}

pub(super) fn shows(screen: &[String], text: &str) -> bool {
    test_support::shows(screen, text)
}

pub(super) fn go_to(rig: &mut Rig, tab: usize) {
    for _ in 0..tab {
        rig.tap(Key::Right);
    }
}

fn down(rig: &mut Rig, times: usize) {
    for _ in 0..times {
        rig.tap(Key::Down);
    }
}

#[test]
fn opens_on_general_with_its_fields() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.theme = "catppuccin".into())
    })));
    let screen = rig.draw();
    for text in [
        "Config",
        "General",
        "Model",
        "Permissions",
        "Tools",
        "theme: catppuccin",
        "max agents: 4",
        "log level: info",
        "git timeout: 2000 ms",
        "Applies on restart.",
        "←/→ tab · Enter edit · Esc back",
    ] {
        assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
    }
}

#[test]
fn the_model_tab_lists_provider_model_effort_and_mode() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 1);
    let screen = rig.draw();
    for text in [
        "provider: openai",
        "model: gpt-",
        "effort: default",
        "mode: code",
    ] {
        assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
    }
}

#[test]
fn the_permissions_tab_lists_rules_roots_and_add_rows() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| {
            saved.shell_rules = vec!["git status".into(), "make lint".into()];
            saved.read_roots = vec!["~/code/shared".into()];
        })
    })));
    go_to(&mut rig, 2);
    let screen = rig.draw();
    for text in [
        "shell: git status",
        "shell: make lint",
        "+ Add a shell rule…",
        "read root: ~/code/shared",
        "+ Add a read root…",
        "auto approval: off",
        "Default for new sessions.",
        "decision model: unset",
        "sandbox: on",
        "Session rules live in /permissions.",
    ] {
        assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
    }
}

#[test]
fn the_tools_tab_lists_every_limit_with_its_group() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 3);
    let screen = rig.draw();
    assert!(shows(&screen, "Read · read_source_bytes: 10485760"));
    let defaults = miso_core::config::ToolLimits::default();
    let ConfigPrompt { fields, .. } = &rig.prompt;
    assert_eq!(fields[&TabKey::Tools].len(), ToolLimit::ALL.len());
    assert_eq!(defaults.get(ToolLimit::ALL[0]).get(), 10_485_760);
}

#[test]
fn without_a_config_each_tab_says_it_is_not_loaded() {
    let mut rig = rig(None);
    let screen = rig.draw();
    assert!(shows(&screen, "Settings are not loaded yet."));
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), vec![]);
}

#[test]
fn choosing_a_theme_saves_it_and_applies_it_locally() {
    let mut rig = rig(Some(state(|_| {})));
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "dracula"), "{}", screen.join("\n"));
    assert!(!shows(&screen, "max agents"));

    down(&mut rig, 2);
    rig.tap(Key::Enter);

    assert_eq!(rig.sent(), vec![Setting::Theme("dracula".into())]);
    assert_eq!(rig.ui.borrow().select(|ui| ui.theme.as_str()), "dracula");
    assert!(shows(&rig.draw(), "max agents"));
}

#[test]
fn max_agents_opens_an_editor_that_rejects_zero_then_saves() {
    let mut rig = rig(Some(state(|_| {})));
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "max agents:"), "{}", screen.join("\n"));

    rig.tap(Key::Backspace);
    rig.type_text("0");
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "Enter a whole number above 0."));
    assert_eq!(rig.sent(), vec![]);

    rig.tap(Key::Backspace);
    rig.type_text("8");
    assert!(!shows(&rig.draw(), "Enter a whole number"));
    rig.tap(Key::Enter);
    assert_eq!(
        rig.sent(),
        vec![Setting::MaxConcurrentAgents(NonZeroUsize::new(8).unwrap())]
    );
    assert!(shows(&rig.draw(), "max agents: 4"));
}

#[test]
fn a_number_field_applies_an_edit_rebound_in_the_keymap() {
    let keymap = test_support::keymap_binding("editor.line.start", "ctrl+o");
    let mut rig = rig_with(Some(state(|_| {})), Some(keymap));
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    rig.tap(Key::Backspace);
    rig.type_text("2");
    rig.prompt.on_key(&KeyEvent {
        code: Key::Char('o'),
        modifiers: KeyModifiers::CONTROL,
    });
    rig.type_text("1");
    rig.tap(Key::Enter);
    assert_eq!(
        rig.sent(),
        vec![Setting::MaxConcurrentAgents(NonZeroUsize::new(12).unwrap())]
    );
}

#[test]
fn the_default_agent_limit_is_accepted_unchanged() {
    let limit = NonZeroUsize::new(128).unwrap();
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.max_concurrent_agents = limit);
    })));
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), vec![Setting::MaxConcurrentAgents(limit)]);
}

#[test]
fn provider_then_model_saves_the_pair() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(
        shows(&screen, "Current · signed in"),
        "{}",
        screen.join("\n")
    );
    assert!(shows(&screen, "Missing: set OPENROUTER_API_KEY"));

    down(&mut rig, 1);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "openrouter models"), "{}", screen.join("\n"));
    assert!(shows(&screen, "anthropic/claude-opus-5.5"));

    down(&mut rig, 3);
    rig.tap(Key::Enter);
    let expected: ModelId = "openrouter/anthropic/claude-opus-5.5".parse().unwrap();
    assert_eq!(rig.sent(), vec![Setting::Model(expected)]);
    assert!(shows(&rig.draw(), "provider:"));
}

#[test]
fn a_configured_profiles_model_list_shows_its_mapping_then_its_extra_models() {
    let config: miso_core::config::Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\", \"extra/a\"]\n",
    )
    .unwrap();
    let names = ModelNames::new(BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]));
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.model = "cf/alpha".parse().unwrap())
    })));
    rig.ui.borrow_mut().dispatch(UiAction::ProviderModels {
        provider_table: config.providers,
        model_names: names,
    });
    rig.ui.borrow_mut().dispatch(UiAction::OpenConfig(
        vec![ProviderStatus {
            kind: ProviderId::new("cf").unwrap(),
            status: CredentialStatus::Available,
            current: true,
        }],
        None,
    ));
    go_to(&mut rig, 1);
    down(&mut rig, 1);
    rig.tap(Key::Enter);

    let screen = rig.draw().join("\n");
    let order: Vec<usize> = ["alpha", "zeta", "extra/a", "extra/b"]
        .iter()
        .map(|label| {
            screen
                .find(label)
                .unwrap_or_else(|| panic!("{label} is listed:\n{screen}"))
        })
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "mapping then extra models, each alphabetical:\n{screen}"
    );
}

#[test]
fn effort_default_saves_none() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.reasoning_effort = Some(Effort::High))
    })));
    go_to(&mut rig, 1);
    down(&mut rig, 2);
    rig.tap(Key::Enter);
    // `high` is highlighted; `default` is three rows up.
    for _ in 0..3 {
        rig.tap(Key::Up);
    }
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), vec![Setting::ReasoningEffort(None)]);
}

#[test]
fn a_locked_row_cannot_be_opened_and_the_banner_names_the_variable() {
    let locks = BTreeMap::from([(
        SettingKey::Model,
        EnvLock {
            var: "MISO_MODEL",
            value: "openrouter/anthropic/claude-opus-5-5".into(),
        },
    )]);
    let mut rig = rig(Some(ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        locks,
        Path::new("/cfg/miso.toml"),
    )));
    go_to(&mut rig, 1);
    let screen = rig.draw();
    assert!(shows(
        &screen,
        "Set by MISO_MODEL = openrouter/anthropic/claude-opus-5-5"
    ));
    assert!(shows(&screen, "set by MISO_MODEL"));

    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "provider: openai"), "stayed on the form");
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "model: gpt-"));
    assert_eq!(rig.sent(), vec![]);
}

#[test]
fn a_failed_save_shows_on_the_tab_that_owns_the_key() {
    let mut rig = rig(Some(state(|state| {
        state.save_error = Some(Arc::new((
            SettingKey::Theme,
            "Failed to write config file: Permission denied".into(),
        )));
    })));
    let screen = rig.draw();
    assert!(shows(
        &screen,
        "Not saved: Failed to write config file: Permission denied"
    ));
    go_to(&mut rig, 1);
    assert!(!shows(&rig.draw(), "Not saved"));
}

#[test]
fn a_failed_save_of_the_exit_flush_shows_on_general() {
    let mut rig = rig(Some(state(|state| {
        state.save_error = Some(Arc::new((
            SettingKey::FlushOnExit,
            "Failed to write config file: Permission denied".into(),
        )));
    })));
    assert!(shows(&rig.draw(), "Not saved"));
    go_to(&mut rig, 2);
    assert!(!shows(&rig.draw(), "Not saved"));
}

#[test]
fn adding_a_shell_rule_validates_then_saves_the_whole_list() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.shell_rules = vec!["git status".into()])
    })));
    go_to(&mut rig, 2);
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "shell rule:"));

    rig.type_text("ls * -l");
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "Not a shell rule"));
    assert_eq!(rig.sent(), vec![]);

    for _ in 0..7 {
        rig.tap(Key::Backspace);
    }
    rig.type_text("cargo test *");
    rig.tap(Key::Enter);

    assert_eq!(
        rig.sent(),
        vec![Setting::ShellRules(vec![
            "git status".into(),
            "cargo test *".into()
        ])]
    );
}

#[test]
fn removing_a_shell_rule_saves_the_list_without_it() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| {
            saved.shell_rules = vec!["git status".into(), "make lint".into()]
        })
    })));
    go_to(&mut rig, 2);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "Remove"), "{}", screen.join("\n"));
    assert!(shows(&screen, "shell rule: git status"));

    rig.tap(Key::Enter);
    assert_eq!(
        rig.sent(),
        vec![Setting::ShellRules(vec!["make lint".into()])]
    );
}

/// The setting choosing Remove sends for the rule at `at` of `rules`, once another Client has
/// published `published` while that rule's Values view was open.
fn removed_after(rules: &[&str], at: usize, published: &[&str]) -> Vec<Setting> {
    let shown: Vec<String> = rules.iter().map(|rule| (*rule).to_owned()).collect();
    let later: Vec<String> = published.iter().map(|rule| (*rule).to_owned()).collect();
    let mut harness = rig(Some(state(|state| {
        saved(state, |saved| saved.shell_rules = shown)
    })));
    go_to(&mut harness, 2);
    down(&mut harness, at);
    harness.tap(Key::Enter);
    harness.publish(state(|state| {
        saved(state, |saved| saved.shell_rules = later)
    }));
    harness.tap(Key::Enter);
    harness.sent()
}

#[test]
fn a_removal_after_the_list_moved_removes_the_entry_named() {
    // Reordered: `git status` is no longer at the index the open view was built from.
    assert_eq!(
        removed_after(
            &["git status", "make lint"],
            0,
            &["make lint", "git status"]
        ),
        vec![Setting::ShellRules(vec!["make lint".into()])]
    );
    // Shrank: `cargo test *` moved up from the index the open view was built from.
    assert_eq!(
        removed_after(
            &["git status", "make lint", "cargo test *"],
            2,
            &["make lint", "cargo test *"]
        ),
        vec![Setting::ShellRules(vec!["make lint".into()])]
    );
    // Already gone: there is nothing to save.
    assert_eq!(removed_after(&["git status"], 0, &["make lint"]), vec![]);
}

#[test]
fn a_blank_read_root_is_refused() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 2);
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "Enter a path."));
    assert_eq!(rig.sent(), vec![]);
}

#[test]
fn auto_approval_picker_toggles_between_on_and_off() {
    {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 2);
        down(&mut rig, 2);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        assert!(shows(&screen, "auto approval"), "{}", screen.join("\n"));
        assert!(shows(&screen, "on"));
        assert!(shows(&screen, "off"));

        rig.tap(Key::Up);
        rig.tap(Key::Enter);
        assert_eq!(rig.sent(), vec![Setting::AutoApproval(true)]);
        assert!(shows(&rig.draw(), "+ Add a shell rule"));
    }

    // When currently on, "off" is one row down.
    {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.auto_approval = true);
        })));
        go_to(&mut rig, 2);
        assert!(shows(&rig.draw(), "auto approval: on"));
        down(&mut rig, 2);
        rig.tap(Key::Enter);
        rig.tap(Key::Down);
        rig.tap(Key::Enter);
        assert_eq!(rig.sent(), vec![Setting::AutoApproval(false)]);
    }
}

#[test]
fn sandbox_mode_picker_lists_the_modes_and_saves_the_choice() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 2);
    let screen = rig.draw();
    assert!(shows(&screen, "sandbox: on"), "{}", screen.join("\n"));

    down(&mut rig, 4);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    for text in [
        "sandbox",
        "on",
        "off",
        "Allowed commands run with limited access.",
        "Allowed commands run with your full access.",
    ] {
        assert!(shows(&screen, text), "{text}:\n{}", screen.join("\n"));
    }
    assert!(!shows(&screen, "decision model"));

    rig.tap(Key::Down);
    rig.tap(Key::Enter);
    assert_eq!(rig.sent(), vec![Setting::SandboxMode(SandboxMode::Off)]);
    assert!(shows(&rig.draw(), "+ Add a shell rule"));
}

#[test]
fn the_sandbox_row_shows_the_saved_mode_and_that_it_applies_on_restart() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.sandbox_mode = SandboxMode::Off)
    })));
    go_to(&mut rig, 2);
    let screen = rig.draw();
    assert!(shows(&screen, "sandbox: off"), "{}", screen.join("\n"));
    assert!(shows(&screen, "Applies on restart."));
}

#[test]
fn the_fullscreen_row_saves_and_says_it_applies_the_next_time_miso_starts() {
    let mut rig = rig(Some(state(|state| {
        saved(state, |saved| saved.fullscreen = false)
    })));
    down(&mut rig, 4);

    let screen = rig.draw();
    let at = screen
        .iter()
        .position(|line| line.contains("fullscreen: off"))
        .expect("the fullscreen row is drawn");
    assert!(
        shows(&screen[at..at + 2], "Applies the next time miso starts."),
        "{screen:?}"
    );

    rig.tap(Key::Enter);
    rig.tap(Key::Up);
    rig.tap(Key::Enter);

    assert_eq!(rig.sent(), [Setting::Fullscreen(true)]);
}

#[test]
fn the_flush_on_exit_row_saves_and_says_it_applies_at_quit() {
    let mut rig = rig(Some(state(|_| {})));
    down(&mut rig, 5);

    let screen = rig.draw();
    let at = screen
        .iter()
        .position(|line| line.contains("flush on exit: off"))
        .expect("the flush on exit row is drawn");
    assert!(
        shows(&screen[at..at + 2], "Applies at quit, in fullscreen."),
        "{screen:?}"
    );

    rig.tap(Key::Enter);
    rig.tap(Key::Up);
    rig.tap(Key::Enter);

    assert_eq!(rig.sent(), [Setting::FlushOnExit(true)]);
}

#[test]
fn decision_model_editor_validates_saves_and_clears() {
    let expected: ModelId = "openrouter/anthropic/claude-opus-5.5".parse().unwrap();
    {
        let mut rig = rig(Some(state(|_| {})));
        go_to(&mut rig, 2);
        down(&mut rig, 3);
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "decision model:"));

        rig.type_text("not-a-model");
        rig.tap(Key::Enter);
        assert!(shows(&rig.draw(), "must be written as <provider>/<model>"));
        assert_eq!(rig.sent(), vec![]);

        // Typing clears the inline error.
        rig.tap(Key::Backspace);
        assert!(!shows(&rig.draw(), "must be written as"));

        for _ in 0..10 {
            rig.tap(Key::Backspace);
        }
        rig.type_text("openrouter/anthropic/claude-opus-5.5");
        rig.tap(Key::Enter);
        assert_eq!(
            rig.sent(),
            vec![Setting::DecisionModel(Some(expected.clone()))]
        );
    }

    // Pre-filled with current value; blanking it saves None.
    {
        let mut rig = rig(Some(state(|state| {
            saved(state, |saved| saved.decision_model = Some(expected.clone()));
        })));
        go_to(&mut rig, 2);
        assert!(shows(
            &rig.draw(),
            "decision model: openrouter/anthropic/claude-opus-5.5"
        ));
        down(&mut rig, 3);
        rig.tap(Key::Enter);
        assert!(shows(
            &rig.draw(),
            "decision model: openrouter/anthropic/claude-opus-5.5"
        ));
        for _ in 0..expected.to_string().chars().count() {
            rig.tap(Key::Backspace);
        }
        rig.type_text("   ");
        rig.tap(Key::Enter);
        assert_eq!(rig.sent(), vec![Setting::DecisionModel(None)]);
    }
}

#[test]
fn a_tool_limit_is_edited_and_saved() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 3);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "read_source_bytes:"));
    for _ in 0..8 {
        rig.tap(Key::Backspace);
    }
    rig.type_text("0");
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "Enter a whole number above 0."));
    rig.tap(Key::Backspace);
    rig.type_text("5000");
    rig.tap(Key::Enter);
    assert_eq!(
        rig.sent(),
        vec![Setting::ToolLimit(
            ToolLimit::ReadSourceBytes,
            NonZeroUsize::new(5000).unwrap()
        )]
    );
}

#[test]
fn escape_steps_back_then_closes() {
    let mut rig = rig(Some(state(|_| {})));
    rig.tap(Key::Enter);
    assert!(!shows(&rig.draw(), "max agents"));

    rig.tap(Key::Esc);
    assert!(shows(&rig.draw(), "max agents"));
    assert_eq!(rig.sent(), vec![]);

    // The editor closes on its own Esc and leaves the form.
    down(&mut rig, 1);
    rig.tap(Key::Enter);
    rig.tap(Key::Esc);
    assert!(shows(&rig.draw(), "max agents: 4"));

    // Esc from the form closes the prompt itself, through the UI Store.
    assert!(rig.ui.borrow().select(config_open));
    rig.tap(Key::Esc);
    assert!(!rig.ui.borrow().select(config_open));
}

#[test]
fn a_reopened_prompt_measures_its_fresh_panel_before_any_draw() {
    let mut rig = rig(Some(state(|_| {})));
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    rig.draw();
    let on_the_list = rig.prompt.desired_height(80);

    rig.ui.borrow_mut().dispatch(UiAction::CloseConfig);
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(providers(), None));
    // No draw in between: the measure alone rebuilds the panel on its first tab.
    let fresh = rig.prompt.desired_height(80);
    assert_ne!(fresh, on_the_list);
    let screen = rig.draw();
    assert!(!shows(&screen, "signed in"), "{screen:?}");
}

#[test]
fn config_shows_the_claude_hint_without_claiming_signed_in() {
    for (status, shown) in [
        (CredentialStatus::Available, "Claude Code found"),
        (
            CredentialStatus::Missing {
                hint: "install Claude Code".into(),
            },
            "install Claude Code",
        ),
    ] {
        let mut rig = rig(Some(state(|_| {})));
        let mut entries = providers();
        entries.push(ProviderStatus {
            kind: ProviderId::new("claude-agent").unwrap(),
            status,
            current: false,
        });
        rig.ui
            .borrow_mut()
            .dispatch(UiAction::OpenConfig(entries, None));
        go_to(&mut rig, 1);
        rig.tap(Key::Enter);
        let screen = rig.draw();
        let at = screen
            .iter()
            .position(|line| line.contains("claude-agent"))
            .unwrap_or_else(|| panic!("{}", screen.join("\n")));
        // The note is the row's description, on the line below.
        let note = &screen[at + 1];
        assert!(note.contains(shown), "{}", screen.join("\n"));
        assert!(!note.contains("signed in"), "{note}");
    }
}

#[test]
fn new_providers_replace_the_status_shown() {
    let mut rig = rig(Some(state(|_| {})));
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(Vec::new(), None));
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "Current"));
    assert!(!shows(&screen, "signed in"));
}

#[test]
fn reopened_config_shows_fresh_providers_and_no_stale_draft() {
    let mut rig = rig(Some(state(|_| {})));
    // Leave a draft: the Providers tab with its list open.
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "signed in"));

    rig.ui.borrow_mut().dispatch(UiAction::CloseConfig);
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(providers(), None));
    let screen = rig.draw();
    assert!(
        !shows(&screen, "signed in"),
        "the list left open is gone: {screen:?}"
    );

    // The same providers are listed again once it is navigated to.
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    assert!(shows(&rig.draw(), "signed in"));
}

#[test]
fn reopened_config_lists_the_providers_it_is_given_now() {
    let mut rig = rig(Some(state(|_| {})));
    rig.ui.borrow_mut().dispatch(UiAction::CloseConfig);
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(Vec::new(), None));
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    assert!(!shows(&rig.draw(), "signed in"));
}

#[test]
fn a_configured_profile_with_an_unset_variable_shows_its_hint_in_the_provider_list() {
    let mut rig = rig(Some(state(|_| {})));
    rig.ui.borrow_mut().dispatch(UiAction::OpenConfig(
        vec![
            ProviderStatus {
                kind: ProviderId::new("openai").unwrap(),
                status: CredentialStatus::Available,
                current: true,
            },
            ProviderStatus {
                kind: ProviderId::new("cf").unwrap(),
                status: CredentialStatus::Missing {
                    hint: "set CF_TOKEN".into(),
                },
                current: false,
            },
        ],
        None,
    ));
    go_to(&mut rig, 1);
    rig.tap(Key::Enter);
    let screen = rig.draw();
    assert!(shows(&screen, "cf"), "{screen:?}");
    assert!(shows(&screen, "Missing: set CF_TOKEN"), "{screen:?}");
}

#[test]
fn opened_on_the_mcp_tab_without_providers_the_model_tab_still_saves_a_provider_and_model() {
    let mut rig = rig(Some(state(|_| {})));
    rig.ui.borrow_mut().dispatch(UiAction::CloseConfig);
    // What `/mcp` opens with: no provider list.
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(Vec::new(), Some(TabKey::Mcp)));
    let screen = rig.draw();
    assert!(shows(&screen, "No MCP servers"), "{screen:?}");

    for _ in 0..3 {
        rig.tap(Key::Left);
    }
    rig.tap(Key::Enter);
    let screen = rig.draw();
    // The hints are the only thing the empty list loses.
    assert!(shows(&screen, "Current"), "{screen:?}");
    assert!(!shows(&screen, "signed in"), "{screen:?}");
    assert!(shows(&screen, "openrouter"), "{screen:?}");

    down(&mut rig, 1);
    rig.tap(Key::Enter);
    down(&mut rig, 3);
    rig.tap(Key::Enter);
    let expected: ModelId = "openrouter/anthropic/claude-opus-5.5".parse().unwrap();
    assert_eq!(rig.sent(), vec![Setting::Model(expected)]);
}
