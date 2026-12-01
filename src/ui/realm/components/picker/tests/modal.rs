//! The Modal pickers: Help, Agents, Models, Modes, Themes and Providers. They take the keys from
//! the Screen, hide the Composer, and act on the stores themselves.

use super::*;
use crate::agent::protocol::ProviderEntry;
use crate::auth::CredentialStatus;
use crate::config::ProviderKind;
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::submit::send_submission;
use crate::ui::store::agent::{SubmissionSource, mode};
use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
use crate::ui::store::turn::{SessionTurnMemo, TurnSummary, shown_turn};
use crate::ui::store::ui::ActiveTheme;
use crate::ui::store::ui::{hidden_children, inspected, modal_picker_open};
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
    fn asks_for_providers(&mut self, entries: Vec<ProviderEntry>) {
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

    fn sent_commands(&mut self) -> Vec<Command> {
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

fn providers(openrouter: CredentialStatus) -> Vec<ProviderEntry> {
    vec![
        ProviderEntry {
            provider: ProviderKind::OpenAi,
            status: CredentialStatus::Available,
            current: true,
        },
        ProviderEntry {
            provider: ProviderKind::OpenRouter,
            status: openrouter,
            current: false,
        },
    ]
}

/// A Picker over an Agent whose root lists one running child, `Reviewer`.
fn with_a_running_child() -> (Fixture, LiveFixture, uuid::Uuid) {
    let mut live = LiveFixture::new();
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = AgentStore::new(live.view.clone(), tx);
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

    let Command::SetModel(_) = fixture.sent.try_recv().expect("a model was chosen") else {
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

    assert_eq!(fixture.sent_commands(), [Command::SetMode("plan".into())]);
    assert!(!fixture.is_open());
}

#[test]
fn a_picked_mode_is_shown_only_once_a_session_carries_it() {
    let mut live = LiveFixture::new();
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = AgentStore::new(live.view.clone(), tx);
    agent.pin_root();
    let mut fixture = fixture_over(agent, sent);
    fixture.asks_for(PickerKind::Modes);

    fixture.presses(Key::Down);
    fixture.presses(Key::Enter);

    assert_eq!(fixture.sent_commands(), [Command::SetMode("plan".into())]);
    assert_eq!(mode(&fixture.agent.borrow(), "code"), "code");

    live.live
        .edit_for_test(|session| session.live_mut().set_mode("plan"));
    fixture.agent.borrow_mut().pin_root();

    assert_eq!(mode(&fixture.agent.borrow(), "code"), "plan");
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
        [Command::SetMode("code".into())],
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
        .dispatch(UiAction::OpenConfig(Vec::new()));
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
fn space_in_the_agents_picker_hides_and_shows_the_running_child() {
    let (mut fixture, _live, child) = with_a_running_child();
    fixture.asks_for(PickerKind::Agents);
    assert!(fixture.drawn().contains("visible"), "{}", fixture.drawn());

    fixture.presses(Key::Char(' '));
    assert!(fixture.ui.borrow().select(hidden_children).contains(&child));
    assert!(fixture.drawn().contains("hidden"), "{}", fixture.drawn());
    assert_eq!(fixture.picker.desired_height(80), 1);
    assert!(fixture.drawn().contains("Reviewer"), "{}", fixture.drawn());

    fixture.presses(Key::Char(' '));
    assert!(fixture.ui.borrow().select(hidden_children).is_empty());
    assert!(fixture.drawn().contains("visible"), "{}", fixture.drawn());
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
        ["openrouter/moonshotai/kimi-k3.1-pro"
            .parse()
            .map(Command::SetModel)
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
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut fixture = fixture_over(AgentStore::detached().with_sink(tx), sent)
        .with_startup(custom_model_startup());
    fixture.asks_for(PickerKind::Models);

    let drawn = fixture.drawn();
    assert!(
        drawn.contains("custom/model - Current session model [current]"),
        "an unlisted model in force is added and marked:\n{drawn}"
    );
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        ["openai/custom/model"
            .parse()
            .map(Command::SetModel)
            .unwrap()]
    );
}

#[test]
fn a_model_pick_is_pending_so_the_picker_reopens_on_it_before_any_session() {
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut fixture = fixture_over(AgentStore::detached().with_sink(tx), sent)
        .with_startup(custom_model_startup());
    fixture.asks_for(PickerKind::Models);

    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        ["openai/gpt-5.6-luna"
            .parse()
            .map(Command::SetModel)
            .unwrap()]
    );
    assert!(!fixture.is_open());
    fixture.asks_for(PickerKind::Models);

    let row = current_row(&fixture.drawn());
    assert!(row.contains("openai/gpt-5.6-luna"), "{row}");
    assert!(
        row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "it reopens with the pending model highlighted: {row}"
    );
}

#[test]
fn a_model_the_agent_cannot_be_sent_is_not_marked_current() {
    let (tx, gone) = tokio::sync::mpsc::unbounded_channel();
    drop(gone);
    let (_unused, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut fixture = fixture_over(AgentStore::detached().with_sink(tx), sent)
        .with_startup(custom_model_startup());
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
    live.live.edit_for_test(|session| {
        crate::agent::types::apply_model(session, "openrouter/moonshotai/kimi-k3".parse().unwrap())
    });
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = AgentStore::new(live.view.clone(), tx);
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
    let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let mut agent = AgentStore::new(live.view.clone(), tx);
    agent.pin_root();
    let mut fixture = fixture_over(agent, sent);
    fixture.asks_for_providers(providers(CredentialStatus::Available));

    live.live.edit_for_test(|session| {
        crate::agent::types::apply_model(session, "openai/zz-custom".parse().unwrap())
    });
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
