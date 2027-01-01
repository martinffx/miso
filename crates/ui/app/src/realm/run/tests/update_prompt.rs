//! The Update Prompt in the running UI: what opens it and what closes it.

use super::*;
use miso_client::{Inbound, SelfUpdateStatus, ServerMessage, ServerResult};
use miso_core::config::ConfigState;
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::screen::PromptKind;
use miso_ui_store::test_support::answered;
use std::path::Path;
use tuirealm::event::Key;

const OFFER: &str = "miso 0.3.0 is available";
const NOTICE: &str = "miso 0.3.0 is available · /update";

fn available() -> SelfUpdateStatus {
    SelfUpdateStatus::Available {
        version: "0.3.0".parse().unwrap(),
    }
}

/// A harness whose Session carries the default config, so `update` is `ask`.
fn harness() -> UiHarness {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let config = Arc::new(ConfigState::for_test_on(
        miso_core::config::Config::on_openai().model,
        Default::default(),
        Path::new("/cfg/miso.toml"),
    ));
    harness
        .model
        .update_published(|root| root.live_mut().set_config(config));
    harness.frame();
    harness
}

fn wire(harness: &UiHarness) -> FakeConnection {
    harness.model.publisher.as_ref().unwrap().wire.clone()
}

/// The Daemon sends `message`, and a frame draws it.
fn arrives(harness: &mut UiHarness, inbound: Inbound) -> String {
    wire(harness).arrive(inbound);
    harness.frame()
}

fn told(harness: &mut UiHarness, status: SelfUpdateStatus) -> String {
    let message = ServerMessage::SelfUpdateStatus(status);
    arrives(harness, Inbound::Message(message))
}

/// `/update`, and the Daemon's answer to its check.
fn update(harness: &mut UiHarness, status: SelfUpdateStatus) -> String {
    harness.model.submit_composer("/update".into());
    let id = wire(harness).sent().last().expect("a check").id;
    arrives(harness, answered(id, ServerResult::SelfUpdate(status)))
}

fn shown(harness: &UiHarness) -> Option<PromptKind> {
    harness.model.screen().prompt
}

#[test]
fn a_release_at_launch_asks_in_place_of_the_notice() {
    let mut harness = harness();

    let frame = told(&mut harness, available());

    assert_eq!(shown(&harness), Some(PromptKind::Update), "{frame}");
    assert!(frame.contains(OFFER), "{frame}");
    assert!(!frame.contains(NOTICE), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Update));
}

#[test]
fn a_release_found_mid_session_shows_only_a_notice() {
    let mut harness = harness();
    told(&mut harness, SelfUpdateStatus::Current);

    let frame = told(&mut harness, available());

    assert_eq!(shown(&harness), None, "{frame}");
    assert!(frame.contains(NOTICE), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn esc_closes_it_until_update_asks_again() {
    let mut harness = harness();
    told(&mut harness, available());

    harness.key(Key::Esc);
    let frame = told(&mut harness, available());
    assert_eq!(shown(&harness), None, "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));

    for _ in 0..2 {
        let frame = update(&mut harness, available());
        assert_eq!(shown(&harness), Some(PromptKind::Update), "{frame}");
        assert!(!frame.contains(NOTICE), "{frame}");
        harness.key(Key::Esc);
        harness.frame();
        assert_eq!(shown(&harness), None);
    }
}

#[test]
fn an_answer_in_another_miso_closes_it() {
    let mut harness = harness();
    told(&mut harness, available());

    let frame = told(&mut harness, SelfUpdateStatus::Current);
    assert_eq!(shown(&harness), None, "{frame}");

    // Another Miso's `/update` takes no keyboard here.
    told(&mut harness, available());
    assert_eq!(shown(&harness), None);
}

#[test]
fn a_stopped_daemon_hides_it() {
    let mut harness = harness();
    told(&mut harness, available());

    let stopped = Inbound::Message(ServerMessage::DaemonStopped);
    let frame = arrives(&mut harness, stopped);

    assert_eq!(shown(&harness), None, "{frame}");
}
