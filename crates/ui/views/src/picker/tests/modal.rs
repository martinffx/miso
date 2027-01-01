//! The Modal pickers: Help, Agents, Models, Modes and Themes. They take the keys from
//! the Screen, hide the Composer, and act on the stores themselves.

use super::*;
use crate::submit::send_submission;
use miso_core::config::ThemeName;
use miso_core::config::{ConfigState, EnvLock, ProviderId, Setting, SettingKey};
use miso_core::credentials::CredentialStatus;
use miso_core::protocol::ProviderStatus;
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
use miso_ui_store::ui::{inspected, modal_picker_open};
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

impl Fixture {
    /// Something asks for `kind`, as the Composer does for `?`.
    pub(super) fn asks_for(&mut self, kind: PickerKind) {
        let request = kind.into();
        self.ui.borrow_mut().dispatch(UiAction::OpenPicker(request));
        self.event();
        self.screen_gives_the_keys();
    }

    /// The Screen gives the keys to an open Modal, and the application tells the Picker.
    fn screen_gives_the_keys(&mut self) {
        let focus = self.ui.borrow().select(modal_picker_open);
        self.picker.attr(Attribute::Focus, AttrValue::Flag(focus));
    }

    /// The Agent answers `/model` with `entries`.
    pub(super) fn asks_for_models(&mut self, entries: Vec<ProviderStatus>) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Models(Arc::new(
                entries,
            ))));
        self.event();
        self.screen_gives_the_keys();
    }

    /// A key reaches the Picker, which has the keys.
    pub(super) fn presses(&mut self, code: Key) {
        self.presses_with(code, KeyModifiers::NONE);
    }

    fn presses_with(&mut self, code: Key, modifiers: KeyModifiers) {
        self.picker
            .on(&Event::Keyboard(KeyEvent { code, modifiers }));
    }

    pub(super) fn types(&mut self, text: &str) {
        for ch in text.chars() {
            self.presses(Key::Char(ch));
        }
    }

    pub(super) fn sent_commands(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
    }

    fn theme_name(&self) -> &'static str {
        self.ui.borrow().select(|ui| ui.theme.as_str())
    }
}

pub(super) fn providers(openrouter: CredentialStatus) -> Vec<ProviderStatus> {
    vec![
        ProviderStatus {
            kind: ProviderId::new("openai").unwrap(),
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderStatus {
            kind: ProviderId::new("openrouter").unwrap(),
            status: openrouter,
            current: false,
        },
    ]
}

/// A Picker over an Agent whose root lists one running child, `Reviewer`.
fn with_a_running_child() -> (Fixture, LiveFixture, uuid::Uuid) {
    let mut live = LiveFixture::new();
    let sent = live.receiver();
    let mut agent = live.store();
    let child = child_with_outcome(live.live.session(), "Reviewer", None);
    publish_child(&mut live, &mut agent, child.clone());
    (fixture_over(agent, sent), live, child.id())
}

#[test]
fn selecting_a_model_sends_set_model_and_closes() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Models);
    assert!(fixture.is_open());

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    let Action::SetModel(_) = fixture.sent.try_recv().expect("a model was chosen") else {
        panic!("expected SetModel");
    };
    assert!(!fixture.is_open());
}

#[test]
fn selecting_a_mode_sends_set_mode_and_closes() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Modes);

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(fixture.sent_commands(), [Action::SetMode("plan".into())]);
    assert!(!fixture.is_open());
}

/// A Picker over an Agent whose Session has a loaded config with `locks` in force.
fn fixture_with_config(locks: &[(SettingKey, &'static str)]) -> Fixture {
    let mut live = LiveFixture::new();
    let locks = locks
        .iter()
        .map(|(key, var)| {
            (
                *key,
                EnvLock {
                    var,
                    value: String::new(),
                },
            )
        })
        .collect();
    let config = ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        locks,
        std::path::Path::new("/cfg/miso.toml"),
    );
    live.live
        .change(|draft| draft.live_mut().set_config(Arc::new(config)));
    let sent = live.receiver();
    let mut agent = live.store();
    agent.pin_root();
    fixture_over(agent, sent)
}

#[test]
fn a_theme_pick_with_a_config_is_shown_and_saved() {
    let mut fixture = fixture_with_config(&[]);
    fixture.asks_for(PickerKind::Themes);

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(fixture.theme_name(), "catppuccin");
    assert_eq!(
        fixture.sent_commands(),
        [Action::SetSetting(Setting::Theme("catppuccin".into()))]
    );
}

#[test]
fn a_theme_pick_locked_by_the_environment_is_shown_and_saves_nothing() {
    let mut fixture = fixture_with_config(&[(SettingKey::Theme, "MISO_THEME")]);
    fixture.asks_for(PickerKind::Themes);

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(fixture.theme_name(), "catppuccin");
    assert!(fixture.sent_commands().is_empty());
}

#[test]
fn a_mode_pick_with_a_config_is_saved() {
    let mut fixture = fixture_with_config(&[]);
    fixture.asks_for(PickerKind::Modes);

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        [Action::SetSetting(Setting::Mode("plan".into()))]
    );
    assert!(!fixture.is_open());
}

#[test]
fn a_model_pick_with_a_config_is_saved_and_one_locked_by_the_environment_is_not() {
    let pick = |locks: &[(SettingKey, &'static str)]| {
        let mut fixture = fixture_with_config(locks);
        fixture.asks_for(PickerKind::Models);
        fixture.presses(Key::Down);
        fixture.presses(Key::Enter);
        fixture.sent_commands()
    };

    let saved = pick(&[]);
    let session_only = pick(&[(SettingKey::Model, "MISO_MODEL")]);
    let [Action::SetSetting(Setting::Model(saved))] = saved.as_slice() else {
        panic!("expected SetSetting(Model), got {saved:?}");
    };
    let [Action::SetModel(session_only)] = session_only.as_slice() else {
        panic!("expected SetModel, got {session_only:?}");
    };
    assert_eq!(saved, session_only);
}

#[test]
fn a_model_from_another_provider_is_saved_with_a_config() {
    let mut fixture = fixture_with_config(&[]);
    fixture.asks_for_models(providers(CredentialStatus::Available));
    fixture.types("kimi-k3.1");
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        ["openrouter/moonshotai/kimi-k3.1-pro"
            .parse()
            .map(|model| Action::SetSetting(Setting::Model(model)))
            .unwrap()]
    );
}

#[test]
fn selecting_a_theme_changes_it_in_the_ui_store_and_sends_nothing() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Themes);
    assert_eq!(fixture.theme_name(), "default");

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(fixture.theme_name(), "catppuccin");
    assert!(fixture.sent_commands().is_empty());
    assert!(!fixture.is_open());
}

#[test]
fn the_modals_start_on_the_current_row() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Modes);
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        [Action::SetMode("code".into())],
        "no key moved off the current mode"
    );
}

#[test]
fn escape_and_ctrl_c_close_a_modal_and_send_nothing() {
    for close in [
        (Key::Esc, KeyModifiers::NONE),
        (Key::Char('c'), KeyModifiers::CONTROL),
    ] {
        let mut fixture = fixture();
        fixture.asks_for(PickerKind::Models);

        fixture.presses_with(close.0, close.1);

        assert!(!fixture.is_open(), "{close:?}");
        assert!(fixture.sent_commands().is_empty());
        fixture.presses(Key::Enter);
        assert!(
            fixture.sent_commands().is_empty(),
            "nothing is open to choose from"
        );
    }
}

#[test]
fn up_down_and_ctrl_n_ctrl_p_move_the_highlight() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Themes);

    fixture.presses_with(Key::Char('n'), KeyModifiers::CONTROL);
    fixture.presses(Key::Down);
    fixture.presses_with(Key::Char('p'), KeyModifiers::CONTROL);
    fixture.presses(Key::Up);
    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.theme_name(),
        "solarized",
        "up from the first row wraps"
    );
}

#[test]
fn typing_filters_the_rows_and_backspace_widens_them() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Themes);

    fixture.types("drac");
    assert_eq!(fixture.picker.desired_height(80), 1, "{}", fixture.drawn());
    let drawn = fixture.drawn();
    assert!(drawn.contains("dracula"), "{drawn}");
    assert!(!drawn.contains("catppuccin"), "{drawn}");
    fixture.presses(Key::Backspace);
    fixture.types("c");
    assert!(
        fixture.drawn().contains("drac"),
        "the query is on the title row"
    );
    fixture.presses(Key::Backspace);
    fixture.presses(Key::Backspace);
    fixture.presses(Key::Backspace);
    fixture.presses(Key::Backspace);
    assert_eq!(
        fixture.picker.desired_height(80),
        5,
        "an empty query lists them all"
    );
    fixture.types("dracula");
    fixture.presses(Key::Enter);

    assert_eq!(fixture.theme_name(), "dracula");
}

#[test]
fn a_modal_is_drawn_with_its_title_and_close_hint_and_hides_the_composer() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Themes);

    let drawn = fixture.drawn();
    assert!(drawn.contains("Themes"), "{drawn}");
    assert!(drawn.contains("Esc to close"), "{drawn}");
    assert!(fixture.ui.borrow().select(modal_picker_open));
    assert_eq!(fixture.picker.desired_height(80), 5, "a row per theme");
}

#[test]
fn help_closes_on_q_or_question_mark_and_has_nothing_to_filter() {
    for dismiss in ['q', '?'] {
        let mut fixture = fixture();
        fixture.asks_for(PickerKind::Help);
        assert_eq!(fixture.picker.desired_height(80), 3, "a fixed body");

        fixture.presses(Key::Char('x'));
        fixture.presses(Key::Backspace);
        fixture.presses(Key::Down);
        assert!(fixture.is_open());
        assert!(fixture.drawn().contains("? for help menu"));

        fixture.presses(Key::Char(dismiss));
        assert!(!fixture.is_open(), "{dismiss}");
    }
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Help);
    fixture.presses(Key::Enter);
    assert!(!fixture.is_open(), "Enter dismisses it too");
}

#[test]
fn the_key_that_asked_for_a_modal_is_not_the_modals() {
    let mut fixture = fixture();
    // `?` asked for Help; the Picker, not yet focused, is handed the same event.
    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Help));
    fixture.presses(Key::Char('?'));

    assert!(fixture.is_open());
    fixture.screen_gives_the_keys();
    fixture.presses(Key::Char('?'));
    assert!(!fixture.is_open(), "the next one is");
}

#[test]
fn a_modal_reads_no_keys_when_a_prompt_has_them() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Models);
    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenConfig(Vec::new(), None));
    // The Screen gives the keys to the Config Prompt: the Picker loses the keyboard.
    fixture
        .picker
        .attr(Attribute::Focus, AttrValue::Flag(false));

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert!(fixture.sent_commands().is_empty());
}

#[test]
fn a_modal_does_not_open_while_a_submission_awaits() {
    let mut fixture = fixture();
    send_submission(
        &fixture.agent,
        &fixture.ui,
        &Shared::default(),
        &Shared::new(ComposerStore::new(Arc::default())),
        "hello".to_string(),
        SubmissionSource::Picker,
    );
    fixture.sent_commands();

    fixture.asks_for(PickerKind::Models);

    assert!(!fixture.is_open(), "the request is withdrawn");
}

#[test]
fn enter_in_a_modal_waits_for_the_answer_to_a_submission() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Modes);
    send_submission(
        &fixture.agent,
        &fixture.ui,
        &Shared::default(),
        &Shared::new(ComposerStore::new(Arc::default())),
        "hello".to_string(),
        SubmissionSource::Picker,
    );
    fixture.sent_commands();

    fixture.presses(Key::Enter);

    assert!(fixture.sent_commands().is_empty());
    assert!(fixture.is_open());
}

#[test]
fn asking_for_another_picker_replaces_the_modal() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Models);
    fixture.asks_for(PickerKind::Themes);

    assert!(fixture.drawn().contains("Themes"), "{}", fixture.drawn());
}

#[test]
fn a_close_requested_elsewhere_closes_the_modal() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Models);

    fixture.ui.borrow_mut().dispatch(UiAction::ClosePicker);
    fixture.event();

    assert!(!fixture.ui.borrow().select(modal_picker_open));
    assert_eq!(fixture.picker.desired_height(80), 0);
}

#[test]
fn keys_with_no_modal_open_do_nothing() {
    let mut fixture = fixture();
    fixture.presses(Key::Enter);
    fixture.presses(Key::Esc);
    assert!(fixture.sent_commands().is_empty());
}

#[test]
fn agents_without_children_open_nothing() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Agents);

    assert!(!fixture.is_open(), "the request is withdrawn");
}

#[test]
fn enter_in_the_agents_picker_inspects_the_child_and_closes() {
    let (mut fixture, _live, child) = with_a_running_child();
    fixture.asks_for(PickerKind::Agents);
    assert!(fixture.drawn().contains("Reviewer"), "{}", fixture.drawn());

    fixture.presses(Key::Enter);

    assert_eq!(fixture.ui.borrow().select(inspected), Some(child));
    assert!(!fixture.is_open());
}

#[test]
fn the_agents_picker_has_no_space_hint_and_space_filters_like_any_character() {
    let (mut fixture, _live, _child) = with_a_running_child();
    fixture.asks_for(PickerKind::Agents);
    let drawn = fixture.drawn();
    assert!(drawn.contains("Enter inspect"), "{drawn}");
    assert!(!drawn.contains("Space"), "{drawn}");

    fixture.types("Rev");
    assert_eq!(fixture.picker.desired_height(80), 1);
    fixture.presses(Key::Char(' '));
    assert!(
        fixture.drawn().contains("Reviewer"),
        "a trailing space still matches:\n{}",
        fixture.drawn()
    );
    fixture.types("iewer");

    // The query is "Rev iewer": the Space was typed into it, so nothing matches.
    assert!(!fixture.drawn().contains("Reviewer"), "{}", fixture.drawn());
    assert_eq!(
        fixture.ui.borrow().select(picker_open),
        Some(PickerKind::Agents),
        "Space does not close it"
    );
}

#[test]
fn the_agents_rows_follow_the_children_while_it_is_open() {
    let (mut fixture, mut live, _child) = with_a_running_child();
    fixture.asks_for(PickerKind::Agents);
    assert_eq!(fixture.picker.desired_height(80), 1);
    assert!(fixture.drawn().contains("Reviewer"), "{}", fixture.drawn());

    let second = child_with_outcome(live.live.session(), "Second", None);
    {
        let mut agent = fixture.agent.borrow_mut();
        publish_child(&mut live, &mut agent, second);
    }
    fixture.event();

    assert_eq!(fixture.picker.desired_height(80), 2);
    assert!(fixture.drawn().contains("Second"), "{}", fixture.drawn());
}

#[test]
fn a_child_published_while_another_modal_is_open_changes_none_of_its_rows() {
    let (mut fixture, mut live, _child) = with_a_running_child();
    fixture.asks_for(PickerKind::Themes);
    let rows = fixture.drawn();

    let second = child_with_outcome(live.live.session(), "Second", None);
    {
        let mut agent = fixture.agent.borrow_mut();
        publish_child(&mut live, &mut agent, second);
    }
    fixture.event();

    assert_eq!(fixture.drawn(), rows);
}

/// The drawn row marked `[current]`.
pub(super) fn current_row(drawn: &str) -> String {
    drawn
        .lines()
        .find(|row| row.contains("[current]"))
        .unwrap_or_else(|| panic!("a current row is shown:\n{drawn}"))
        .to_string()
}

#[test]
fn the_themes_mark_the_one_in_force() {
    let mut fixture = fixture();

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(ThemeName::Catppuccin));
    fixture.asks_for(PickerKind::Themes);
    let row = current_row(&fixture.drawn());
    assert!(row.contains("Catppuccin Mocha theme"), "{row}");
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.theme_name(),
        "catppuccin",
        "Enter on the current row keeps it"
    );
}

#[test]
fn the_help_modal_lists_the_minimal_shortcuts_only() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Help);

    let drawn = fixture.drawn();
    for shown in ["/ for commands", "@ for file paths", "? for help menu"] {
        assert!(drawn.contains(shown), "{shown}:\n{drawn}");
    }
    for hidden in ["! for bash mode", "/clear", "/model"] {
        assert!(!drawn.contains(hidden), "{hidden}:\n{drawn}");
    }
}

#[test]
fn a_query_with_sound_marks_leaves_the_close_hint_whole() {
    let mut fixture = fixture();
    fixture.asks_for(PickerKind::Themes);
    fixture.types(&"ｶﾞ".repeat(5));
    let drawn = fixture.drawn_at(40, 8);
    assert!(drawn.contains("Esc to close"), "{drawn}");
}
