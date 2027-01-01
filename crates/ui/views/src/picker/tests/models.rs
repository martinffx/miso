//! The Model Picker `/model` opens: the models of every Provider Profile with a credential, the
//! one in force first, then the recent picks, then the rest.

use super::modal::{current_row, providers};
use super::*;
use miso_core::config::{ModelId, ModelNames, ProviderId};
use miso_core::credentials::CredentialStatus;
use miso_core::protocol::ProviderStatus;
use miso_core::recent_models::RecentModels;
use miso_ui_store::test_support::LiveFixture;
use std::path::Path;
use tuirealm::event::Key;

fn id(model: &str) -> ModelId {
    model.parse().unwrap()
}

fn status(name: &str, status: CredentialStatus) -> ProviderStatus {
    ProviderStatus {
        kind: ProviderId::new(name).unwrap(),
        status,
        current: false,
    }
}

fn missing() -> CredentialStatus {
    CredentialStatus::Missing {
        hint: "set KEY".to_string(),
    }
}

/// openai and openrouter with a credential, claude-agent without Claude Code found.
fn every_provider() -> Vec<ProviderStatus> {
    let mut entries = providers(CredentialStatus::Available);
    entries.push(status("claude-agent", missing()));
    entries
}

/// A Picker over a Session on `model`, keeping its recent picks under `dir`.
fn picker_on(model: &str, dir: &Path) -> (Fixture, LiveFixture) {
    let mut live = LiveFixture::new();
    live.edit(|session| miso_core::types::apply_model(session, id(model)));
    let sent = live.receiver();
    let mut agent = live.store();
    agent.pin_root();
    let fixture = fixture_over(agent, sent).with_startup(StartupSelectionMetadata {
        recent_models: Some(recents(dir)),
        ..StartupSelectionMetadata::default()
    });
    (fixture, live)
}

fn recents(dir: &Path) -> RecentModels {
    RecentModels::at(dir.join("recent-models.json"))
}

/// The Model ID of each row, in the order drawn.
fn rows(fixture: &mut Fixture) -> Vec<String> {
    fixture
        .drawn()
        .lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.trim_start_matches(['>', ' '])
                .split(' ')
                .next()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn the_models_of_every_provider_with_a_credential_are_listed_and_a_blocked_one_is_hidden() {
    let dir = tempfile::tempdir().unwrap();
    for (openrouter, listed) in [(CredentialStatus::Available, true), (missing(), false)] {
        let (mut fixture, _live) = picker_on("openai/gpt-6.1-sol", dir.path());
        let mut entries = providers(openrouter);
        entries.push(status("claude-agent", missing()));
        fixture.asks_for_models(entries);

        let rows = rows(&mut fixture);
        assert!(
            rows.iter().any(|row| row == "openai/gpt-6-luna"),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|row| row == "claude-agent/claude-opus-5-5"),
            "claude-agent is only a guess: {rows:?}"
        );
        assert_eq!(
            rows.iter()
                .any(|row| row == "openrouter/moonshotai/kimi-k3"),
            listed,
            "{rows:?}"
        );
    }
}

#[test]
fn the_current_model_leads_then_recent_picks_then_the_rest_alphabetically() {
    let dir = tempfile::tempdir().unwrap();
    let recent = recents(dir.path());
    for model in [
        "openrouter/moonshotai/kimi-k3",
        "openai/gone",
        "openai/gpt-6.1-sol",
        "openai/gpt-6.2-sol",
    ] {
        recent.record(&id(model));
    }
    let (mut fixture, _live) = picker_on("openai/gpt-6.1-sol", dir.path());
    fixture.asks_for_models(every_provider());

    assert_eq!(
        rows(&mut fixture),
        [
            "openai/gpt-6.1-sol",
            "openai/gpt-6.2-sol",
            "openrouter/moonshotai/kimi-k3",
            "claude-agent/claude-opus-5-5",
            "openai/gpt-6-luna",
            "openrouter/anthropic/claude-opus-5.5",
            "openrouter/moonshotai/kimi-k3.1-pro",
        ]
    );
    let drawn = fixture.drawn();
    assert!(
        current_row(&drawn).starts_with("> openai/gpt-6.1-sol - Current session model [current]"),
        "{drawn}"
    );
    assert!(
        drawn.contains("openai/gpt-6.2-sol - Recently used"),
        "{drawn}"
    );
    assert!(
        drawn.lines().any(|line| line.trim() == "openai/gpt-6-luna"),
        "no description: {drawn}"
    );
}

#[test]
fn a_pick_from_another_provider_is_sent_recorded_and_leads_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, mut live) = picker_on("openai/gpt-6.1-sol", dir.path());
    fixture.asks_for_models(every_provider());

    fixture.types("kimi-k3.1");
    fixture.presses(Key::Enter);

    let picked = id("openrouter/moonshotai/kimi-k3.1-pro");
    assert_eq!(fixture.sent_commands(), [Action::SetModel(picked.clone())]);
    assert!(!fixture.is_open());
    assert_eq!(recents(dir.path()).list(), std::slice::from_ref(&picked));

    // The Session still carries the old model: the pick follows it.
    fixture.asks_for_models(every_provider());
    assert_eq!(
        rows(&mut fixture)[..2],
        ["openai/gpt-6.1-sol", "openrouter/moonshotai/kimi-k3.1-pro"]
    );

    live.edit(|session| miso_core::types::apply_model(session, picked.clone()));
    fixture.agent.borrow_mut().drain_inbound();
    fixture.agent.borrow_mut().pin_root();
    fixture.asks_for_models(every_provider());
    assert_eq!(rows(&mut fixture)[0], "openrouter/moonshotai/kimi-k3.1-pro");

    // A later run, on another model, lists it straight after that one.
    let (mut later, _live) = picker_on("openai/gpt-6.2-sol", dir.path());
    later.asks_for_models(every_provider());
    assert_eq!(
        rows(&mut later)[..2],
        ["openai/gpt-6.2-sol", "openrouter/moonshotai/kimi-k3.1-pro"]
    );
}

#[test]
fn a_pick_that_cannot_be_sent_is_not_recorded_or_marked_current() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = LiveFixture::new();
    live.edit(|session| miso_core::types::apply_model(session, id("openai/custom/model")));
    let mut gone = live.store();
    gone.pin_root();
    miso_ui_store::test_support::disconnect(&live.wire, &mut gone);
    let mut fixture = fixture_over(gone, live.receiver()).with_startup(StartupSelectionMetadata {
        recent_models: Some(recents(dir.path())),
        ..StartupSelectionMetadata::default()
    });
    fixture.asks_for(PickerKind::Models);

    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);
    fixture.asks_for(PickerKind::Models);

    assert!(recents(dir.path()).list().is_empty());
    let row = current_row(&fixture.drawn());
    assert!(row.contains("openai/custom/model"), "{row}");
}

#[test]
fn with_no_provider_statuses_the_current_providers_models_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, _live) = picker_on("openrouter/moonshotai/kimi-k3", dir.path());
    fixture.asks_for_models(Vec::new());

    assert_eq!(
        rows(&mut fixture),
        [
            "openrouter/moonshotai/kimi-k3",
            "openrouter/anthropic/claude-opus-5.5",
            "openrouter/moonshotai/kimi-k3.1-pro",
        ]
    );
}

#[test]
fn a_blocked_current_provider_lists_only_the_model_in_force() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, _live) = picker_on("openrouter/moonshotai/kimi-k3", dir.path());
    fixture.asks_for_models(providers(missing()));

    assert_eq!(
        rows(&mut fixture),
        [
            "openrouter/moonshotai/kimi-k3",
            "openai/gpt-6-luna",
            "openai/gpt-6.1-sol",
            "openai/gpt-6.2-sol",
        ]
    );
}

#[test]
fn only_the_whole_model_id_in_force_is_current() {
    let dir = tempfile::tempdir().unwrap();
    // An OpenRouter model spelled like an OpenAI Model ID.
    let (mut fixture, _live) = picker_on("openrouter/openai/gpt-6.1-sol", dir.path());
    fixture.asks_for_models(every_provider());

    let drawn = fixture.drawn();
    assert_eq!(drawn.matches("Current session model").count(), 1, "{drawn}");
    assert!(
        drawn.contains("> openrouter/openai/gpt-6.1-sol - Current session model"),
        "{drawn}"
    );
}

#[test]
fn an_unlisted_model_in_force_has_a_row_and_enter_sends_it_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, _live) = picker_on("openai/custom/model", dir.path());
    fixture.asks_for_models(Vec::new());

    let drawn = fixture.drawn();
    assert!(
        drawn.contains("openai/custom/model - Current session model [current]"),
        "{drawn}"
    );
    fixture.presses(Key::Enter);

    assert_eq!(
        fixture.sent_commands(),
        [Action::SetModel(id("openai/custom/model"))]
    );
}

#[test]
fn a_model_pick_is_pending_so_the_picker_reopens_on_it_before_the_session_carries_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, _live) = picker_on("openai/custom/model", dir.path());
    fixture.asks_for_models(Vec::new());

    fixture.presses(Key::Up);
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        [Action::SetModel(id("openai/gpt-6.2-sol"))]
    );
    fixture.asks_for_models(Vec::new());

    let row = current_row(&fixture.drawn());
    assert!(
        row.starts_with("> openai/gpt-6.2-sol"),
        "it reopens with the pending model highlighted: {row}"
    );
}

#[test]
fn a_modal_one_row_tall_shows_the_highlighted_model_and_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut fixture, _live) = picker_on("openai/gpt-6.1-sol", dir.path());
    fixture.asks_for_models(every_provider());

    let drawn = fixture.drawn_at(80, 1);
    assert!(
        drawn.starts_with("> openai/gpt-6.1-sol"),
        "the choice, not the title:\n{drawn}"
    );
    assert!(!drawn.contains("Esc to close"), "{drawn}");

    fixture.presses(Key::Down);
    let drawn = fixture.drawn_at(80, 1);
    assert!(
        drawn.starts_with("> claude-agent/claude-opus-5-5"),
        "the highlight moved to the next model:\n{drawn}"
    );
}

#[test]
fn a_configured_profile_lists_its_mapping_and_extra_models() {
    let config: miso_core::config::Config = toml::from_str(
        "[providers.cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"chat_completions\"\ncredential = \"CF_TOKEN\"\nmodels_dev = [\"dev\"]\nmodels = [\"extra/b\", \"extra/a\"]\n",
    )
    .unwrap();
    let names = ModelNames::new(BTreeMap::from([(
        "dev".to_string(),
        vec!["zeta".to_string(), "alpha".to_string()],
    )]));
    let dir = tempfile::tempdir().unwrap();
    let (fixture, _live) = picker_on("cf/zeta", dir.path());
    let mut fixture = fixture.with_model_sources(config.providers.clone(), names);
    fixture.asks_for_models(Vec::new());

    assert_eq!(
        rows(&mut fixture),
        ["cf/zeta", "cf/alpha", "cf/extra/a", "cf/extra/b"]
    );
}

#[test]
fn the_active_cli_adds_its_offered_models_to_default() {
    let dir = tempfile::tempdir().unwrap();
    let (fixture, mut live) = picker_on("script/default", dir.path());
    live.edit(|s| {
        miso_core::types::apply_decider(s, |s| {
            s.bind_acp(
                s.settings().model.provider(),
                String::from("external").try_into().unwrap(),
            )
        })
        .unwrap();
    });
    let config: miso_core::config::Config =
        toml::from_str("[providers.script]\ntype='acp'\ncommand='script'\n").unwrap();
    let mut fixture = fixture.with_model_sources(config.providers, ModelNames::default());
    live.live_change(miso_core::types::LiveChange::RuntimeCapabilities(Some(
        std::sync::Arc::new(miso_core::types::RuntimeCapabilities {
            models: vec!["one".into(), "two".into()],
            current_model: Some("two".into()),
            ..Default::default()
        }),
    )));
    fixture.agent.borrow_mut().drain_inbound();
    fixture.agent.borrow_mut().pin_root();
    fixture.asks_for_models(Vec::new());
    assert_eq!(
        rows(&mut fixture),
        ["script/default", "script/one", "script/two"]
    );
    assert!(fixture.drawn().contains("script/two"));
    fixture.types("script/two");
    fixture.presses(Key::Enter);
    assert_eq!(
        fixture.sent_commands(),
        [Action::SetModel(id("script/two"))]
    );
    assert!(miso_ui_store::agent::pending_model(fixture.agent.borrow().state()).is_none());
}
