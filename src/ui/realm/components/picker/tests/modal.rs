//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. They take the keys from
//! the Screen, hide the Composer, and act on the stores themselves.

use super::*;
use crate::agent::protocol::ProviderStatus;
use crate::auth::CredentialStatus;
use crate::config::{ConfigState, EnvLock, ModelNames, ProviderId, Setting, SettingKey};
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::submit::send_submission;
use crate::ui::store::agent::SubmissionSource;
use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
use crate::ui::store::turn::{SessionTurnMemo, TurnSummary, shown_turn};
use crate::ui::store::ui::ActiveTheme;
use crate::ui::store::ui::{inspected, modal_picker_open};
use std::collections::BTreeMap;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

impl Fixture {
    /// Something asks for `kind`, as the Composer does for `?` or the Agent does for `/model`.
    fn asks_for(&mut self, kind: PickerKind) {
        let request = kind.try_into().expect("a kind with no providers to list");
        self.ui.borrow_mut().dispatch(UiAction::OpenPicker(request));
        self.event();
        self.screen_gives_the_keys();
    }

    /// The Screen gives the keys to an open Modal, and the application tells the Picker.
    fn screen_gives_the_keys(&mut self) {
        let focus = self.ui.borrow().select(modal_picker_open);
        self.picker.attr(Attribute::Focus, AttrValue::Flag(focus));
    }

    /// The Agent asks for the Providers picker over `entries`.
    fn asks_for_providers(&mut self, entries: Vec<ProviderStatus>) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Providers(Arc::new(
                entries,
            ))));
        self.event();
        self.screen_gives_the_keys();
    }

    /// A key reaches the Picker, which has the keys.
    fn presses(&mut self, code: Key) {
        self.presses_with(code, KeyModifiers::NONE);
    }

    fn presses_with(&mut self, code: Key, modifiers: KeyModifiers) {
        self.picker
            .on(&Event::Keyboard(KeyEvent { code, modifiers }));
    }

    fn types(&mut self, text: &str) {
        for ch in text.chars() {
            self.presses(Key::Char(ch));
        }
    }

    fn sent_commands(&mut self) -> Vec<Action> {
        std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
    }

    fn theme_name(&self) -> &'static str {
        self.ui.borrow().select(|ui| ui.theme.name)
    }

    fn turn_summary(&self) -> TurnSummary {
        let agent = self.agent.borrow();
        self.ui
            .borrow()
            .select(|ui| shown_turn(&agent, &ui.turn, &mut SessionTurnMemo::default()).summary)
    }

    fn requested(&self) -> Option<PickerKind> {
        self.ui.borrow().select(picker_open)
    }
}

fn providers(openrouter: CredentialStatus) -> Vec<ProviderStatus> {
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
        crate::config::Config::on_openai().model,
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
fn the_providers_chain_saves_its_model_pick_with_a_config() {
    let mut fixture = fixture_with_config(&[]);
    fixture.asks_for_providers(providers(CredentialStatus::Available));
    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        ["openrouter/anthropic/claude-opus-5.5"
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
fn the_providers_chain_picks_a_provider_then_one_of_its_models() {
    let mut fixture = fixture();
    fixture.asks_for_providers(providers(CredentialStatus::Available));
    let drawn = fixture.drawn();
    assert!(drawn.contains("Providers"), "{drawn}");
    assert!(drawn.contains("openrouter"), "{drawn}");

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);
    assert!(
        fixture.sent_commands().is_empty(),
        "a provider is not a model"
    );
    let drawn = fixture.drawn();
    assert!(drawn.contains("Models"), "{drawn}");
    assert!(drawn.contains("moonshotai/kimi-k3.1-pro"), "{drawn}");
    assert!(
        !drawn.contains("gpt-6.1-sol"),
        "only the chosen provider's: {drawn}"
    );
    assert_eq!(fixture.requested(), Some(PickerKind::Providers));

    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        ["openrouter/anthropic/claude-opus-5.5"
            .parse()
            .map(Action::SetModel)
            .unwrap()]
    );
    assert!(!fixture.is_open());
}

#[test]
fn escape_drops_the_whole_providers_chain_at_either_step() {
    for steps in [0, 1] {
        let mut fixture = fixture();
        fixture.asks_for_providers(providers(CredentialStatus::Available));
        if steps == 1 {
            fixture.presses(Key::Enter);
        }

        fixture.presses(Key::Esc);

        assert!(!fixture.is_open(), "{steps}");
        fixture.presses(Key::Enter);
        assert!(fixture.sent_commands().is_empty(), "{steps}");
    }
}

#[test]
fn a_provider_without_a_credential_says_why_and_ends_the_chain() {
    let mut fixture = fixture();
    let missing = CredentialStatus::Missing {
        hint: "set OPENROUTER_API_KEY".to_string(),
    };
    fixture.asks_for_providers(providers(missing));
    assert!(fixture.drawn().contains("set OPENROUTER_API_KEY"));

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert!(fixture.sent_commands().is_empty());
    assert!(!fixture.is_open());
    assert_eq!(
        fixture.turn_summary(),
        TurnSummary::Error("openrouter has no credential: set OPENROUTER_API_KEY".to_string())
    );
}

#[test]
fn claude_agent_without_claude_shows_the_hint_and_still_opens_its_models() {
    for (status, shown) in [
        (CredentialStatus::Available, "Claude Code found"),
        (
            CredentialStatus::Missing {
                hint: "install Claude Code".to_string(),
            },
            "install Claude Code",
        ),
    ] {
        let mut fixture = fixture();
        let mut entries = providers(CredentialStatus::Available);
        entries.push(ProviderStatus {
            kind: ProviderId::new("claude-agent").unwrap(),
            status,
            current: false,
        });
        fixture.asks_for_providers(entries);
        assert!(fixture.drawn().contains(shown), "{shown}");

        fixture.presses(Key::Down);
        fixture.presses(Key::Down);
        fixture.presses(Key::Enter);

        assert!(fixture.is_open(), "{shown}");
        assert!(fixture.drawn().contains("claude-opus-5-5"), "{shown}");
        assert_ne!(
            fixture.turn_summary(),
            TurnSummary::Error("claude-agent has no credential: install Claude Code".to_string())
        );
        fixture.presses(Key::Enter);
        assert_eq!(
            fixture.sent_commands(),
            ["claude-agent/claude-opus-5-5"
                .parse()
                .map(Action::SetModel)
                .unwrap()]
        );
    }
}

#[test]
fn only_the_current_providers_catalog_marks_a_current_model() {
    let marked = |down: bool| {
        let mut fixture = fixture();
        fixture.asks_for_providers(providers(CredentialStatus::Available));
        if down {
            fixture.presses(Key::Down);
        }
        fixture.presses(Key::Enter);
        fixture.drawn().contains("[current]")
    };
    // The Picker's startup model belongs to OpenAI.
    assert!(marked(false));
    assert!(!marked(true));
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

#[test]
fn a_configured_profile_lists_its_mapping_then_its_extra_models() {
    let config: crate::config::Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\", \"extra/a\"]\n",
    )
    .unwrap();
    let names = ModelNames::new(BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]));
    let mut live = LiveFixture::new();
    live.edit(|session| crate::agent::types::apply_model(session, "cf/alpha".parse().unwrap()));
    let mut fixture = fixture_over(live.store(), live.receiver())
        .with_model_sources(config.providers.clone(), names);
    fixture.asks_for(PickerKind::Models);

    let drawn = fixture.drawn();
    let order: Vec<usize> = ["alpha", "zeta", "extra/a", "extra/b"]
        .iter()
        .map(|label| {
            drawn
                .find(label)
                .unwrap_or_else(|| panic!("{label} is listed:\n{drawn}"))
        })
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "mapping then extra models, each alphabetical:\n{drawn}"
    );
}

#[test]
fn built_ins_list_every_models_dev_model_alphabetically() {
    let (table, names) = test_model_sources();
    for (provider, model, expected) in [
        (
            "openai",
            "gpt-6.1-sol",
            [
                "openai/gpt-6-luna",
                "openai/gpt-6.1-sol",
                "openai/gpt-6.2-sol",
            ],
        ),
        (
            "openrouter",
            "moonshotai/kimi-k3",
            [
                "anthropic/claude-opus-5.5",
                "moonshotai/kimi-k3",
                "moonshotai/kimi-k3.1-pro",
            ],
        ),
    ] {
        let mut fixture = fixture_on(&format!("{provider}/{model}"))
            .with_model_sources(table.clone(), names.clone());
        fixture.asks_for(PickerKind::Models);

        let drawn = fixture.drawn();
        let order: Vec<usize> = expected
            .iter()
            .map(|label| {
                drawn
                    .find(label)
                    .unwrap_or_else(|| panic!("{label} is listed for {provider}:\n{drawn}"))
            })
            .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "{provider} lists every model alphabetically:\n{drawn}"
        );
    }
}

#[test]
fn an_empty_cache_lists_no_models_for_a_configured_profile() {
    let config: crate::config::Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\n",
    )
    .unwrap();
    let mut fixture = fixture().with_model_sources(config.providers.clone(), ModelNames::default());
    fixture.asks_for_providers(vec![ProviderStatus {
        kind: ProviderId::new("cf").unwrap(),
        status: CredentialStatus::Available,
        current: false,
    }]);
    fixture.presses(Key::Enter);
    fixture.presses(Key::Enter);

    assert!(
        fixture.sent_commands().is_empty(),
        "no model is listed from an empty cache"
    );
}

/// A Picker over an Agent whose Session is on `model`, as a Client's always is.
fn fixture_on(model: &str) -> Fixture {
    let mut live = LiveFixture::new();
    live.edit(|session| crate::agent::types::apply_model(session, model.parse().unwrap()));
    fixture_over(live.store(), live.receiver())
}

/// A startup selection whose model is `custom/model`, which no catalog lists.
fn custom_model_startup() -> StartupSelectionMetadata {
    StartupSelectionMetadata {
        provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
        current_model: "custom/model".to_string(),
        modes: vec![
            ModeCatalogEntry::new("code", "Code"),
            ModeCatalogEntry::new("plan", "Plan"),
        ],
        current_mode: "code".to_string(),
        ..StartupSelectionMetadata::default()
    }
}

/// The drawn row marked `[current]`.
fn current_row(drawn: &str) -> String {
    drawn
        .lines()
        .find(|row| row.contains("[current]"))
        .unwrap_or_else(|| panic!("a current row is shown:\n{drawn}"))
        .to_string()
}

#[test]
fn the_models_start_on_the_model_in_force_and_enter_sends_it_unchanged() {
    let mut fixture = fixture_on("openai/custom/model").with_startup(custom_model_startup());
    fixture.asks_for(PickerKind::Models);

    let drawn = fixture.drawn();
    assert!(
        drawn.contains("custom/model - Current session model [current]"),
        "an unlisted model in force is added and marked:\n{drawn}"
    );
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        ["openai/custom/model".parse().map(Action::SetModel).unwrap()]
    );
}

#[test]
fn a_model_pick_is_pending_so_the_picker_reopens_on_it_before_the_session_carries_it() {
    let mut fixture = fixture_on("openai/custom/model").with_startup(custom_model_startup());
    fixture.asks_for(PickerKind::Models);

    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        ["openai/gpt-6.2-sol".parse().map(Action::SetModel).unwrap()]
    );
    assert!(!fixture.is_open());
    fixture.asks_for(PickerKind::Models);

    let row = current_row(&fixture.drawn());
    assert!(row.contains("openai/gpt-6.2-sol"), "{row}");
    assert!(
        row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "it reopens with the pending model highlighted: {row}"
    );
}

#[test]
fn a_model_the_agent_cannot_be_sent_is_not_marked_current() {
    let mut live = LiveFixture::new();
    live.edit(|session| {
        crate::agent::types::apply_model(session, "openai/custom/model".parse().unwrap())
    });
    let mut gone = live.store();
    crate::ui::store::test_support::disconnect(&live.wire, &mut gone);
    let mut fixture = fixture_over(gone, live.receiver()).with_startup(custom_model_startup());
    fixture.asks_for(PickerKind::Models);

    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);
    fixture.asks_for(PickerKind::Models);

    let row = current_row(&fixture.drawn());
    assert!(row.contains("custom/model"), "{row}");
}

#[test]
fn the_models_list_the_sessions_provider_and_the_themes_mark_the_one_in_force() {
    let mut live = LiveFixture::new();
    live.edit(|session| {
        crate::agent::types::apply_model(session, "openrouter/moonshotai/kimi-k3".parse().unwrap())
    });
    let sent = live.receiver();
    let mut agent = live.store();
    agent.pin_root();
    let mut fixture = fixture_over(agent, sent);

    fixture.asks_for(PickerKind::Models);
    let drawn = fixture.drawn();
    assert!(drawn.contains("anthropic/claude-opus-5.5"), "{drawn}");
    assert!(
        !drawn.contains("gpt-6.1-sol"),
        "the provider's, not OpenAI's:\n{drawn}"
    );

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("catppuccin"))));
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
fn the_providers_chain_reads_the_model_in_force_when_a_provider_is_chosen() {
    let mut live = LiveFixture::new();
    let sent = live.receiver();
    let mut agent = live.store();
    agent.pin_root();
    let mut fixture = fixture_over(agent, sent);
    fixture.asks_for_providers(providers(CredentialStatus::Available));

    live.edit(|session| {
        crate::agent::types::apply_model(session, "openai/zz-custom".parse().unwrap())
    });
    fixture.agent.borrow_mut().drain_inbound();
    fixture.agent.borrow_mut().pin_root();
    fixture.presses(Key::Enter);

    let row = current_row(&fixture.drawn());
    assert!(row.contains("openai/zz-custom"), "{row}");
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
fn a_configured_profile_without_its_variable_is_unavailable_with_a_hint_naming_it() {
    let mut fixture = fixture();
    let status = |name: &str, status, current| ProviderStatus {
        kind: ProviderId::new(name).unwrap(),
        status,
        current,
    };
    fixture.asks_for_providers(vec![
        status(
            "cf",
            CredentialStatus::Missing {
                hint: "set CF_TOKEN".to_string(),
            },
            true,
        ),
        status("openai", CredentialStatus::Available, false),
    ]);

    let drawn = fixture.drawn();
    assert!(drawn.contains("No credential: set CF_TOKEN"), "{drawn}");

    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.turn_summary(),
        TurnSummary::Error("cf has no credential: set CF_TOKEN".to_string())
    );
}
