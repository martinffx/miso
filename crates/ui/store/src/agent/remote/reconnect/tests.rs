use super::*;
use crate::agent::remote::fake::FakeConnection;
use crate::agent::{AgentStore, SubmissionSource, agent_gone, mode};
use crate::test_support::open_params;
use crate::turn::TurnSummary;
use miso_client::{ClientMessage, Inbound, ServerMessage};
use miso_core::config::{Config, ConfigState, ModelId};
use miso_core::protocol::Action;
use miso_core::types::{LiveChange, Session};
use semver::Version;
use std::sync::Arc;

/// A root in `mode`, with "code" the configured one.
fn root(id: Uuid, mode: &str) -> Session {
    let mut session = Session::default();
    session.set_id_for_test(id);
    let model = Config::on_openai().model;
    let config = ConfigState::for_test_on(model.clone(), Default::default(), "/c".as_ref());
    miso_core::types::apply_model(&mut session, model);
    session.live_mut().set_config(Arc::new(config));
    session.apply_live(&LiveChange::Mode(mode.into()))
}

fn snapshot(session: Session) -> Snapshot {
    let mode = session.live().mode().to_owned();
    let mut snapshot = Snapshot::of(0, session, Vec::new());
    snapshot.live.push(LiveChange::Mode(mode));
    snapshot
}

fn store(session: Session) -> (AgentStore, FakeConnection) {
    let wire = FakeConnection::default();
    let store = AgentStore::remote(Box::new(wire.clone()), open_params(), snapshot(session));
    (store, wire)
}

fn drop_connection(store: &mut AgentStore, wire: &FakeConnection) {
    wire.arrive(Inbound::Disconnected(None));
    store.drain_inbound();
    store.pin_root();
}

fn actions(sent: Vec<ClientMessage>) -> Vec<Action> {
    sent.into_iter()
        .filter_map(|message| match message.call {
            ClientCall::Request(request) => Some(request.action),
            _ => None,
        })
        .collect()
}

#[test]
fn a_reconnect_reports_the_whole_version_it_reached() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "code"));
    let daemon = Version::parse("0.3.0+abc").unwrap();
    wire.reconnects_with_version(Ok(snapshot(root(id, "code"))), daemon.clone());

    drop_connection(&mut store, &wire);

    assert_eq!(store.take_reached(), Some(Reached::Daemon(daemon)));
    assert_eq!(store.take_reached(), None);
}

#[test]
fn a_reconnect_asks_for_the_mode_a_reload_lost() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    wire.reconnects_with(Ok(snapshot(root(id, "code"))));

    drop_connection(&mut store, &wire);

    assert_eq!(actions(wire.sent()), [Action::SetMode("plan".into())]);
    assert_eq!(mode(&store, ""), "code", "until the Daemon says otherwise");
}

#[test]
fn a_mode_the_reload_kept_is_not_asked_for() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    wire.reconnects_with(Ok(snapshot(root(id, "plan"))));

    drop_connection(&mut store, &wire);

    assert_eq!(actions(wire.sent()), []);
}

#[test]
fn a_mode_set_since_the_drop_stands() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    wire.reconnects_with(Ok(snapshot(root(id, "review"))));

    drop_connection(&mut store, &wire);

    assert_eq!(actions(wire.sent()), []);
}

#[test]
fn a_second_drop_before_the_restore_still_asks_for_what_was_shown() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    for _ in 0..2 {
        wire.reconnects_with(Ok(snapshot(root(id, "code"))));
        drop_connection(&mut store, &wire);
    }

    let asked = Action::SetMode("plan".into());
    assert_eq!(actions(wire.sent()), [asked.clone(), asked]);
}

#[test]
fn a_mode_the_user_picks_replaces_what_was_to_be_restored() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    wire.reconnects_with(Ok(snapshot(root(id, "code"))));
    drop_connection(&mut store, &wire);

    store.set_mode("code".into());
    wire.reconnects_with(Ok(snapshot(root(id, "code"))));
    drop_connection(&mut store, &wire);

    let asked = [
        Action::SetMode("plan".into()),
        Action::SetMode("code".into()),
    ];
    assert_eq!(actions(wire.sent()), asked);
}

#[test]
fn a_session_with_no_turns_gets_its_model_back() {
    let id = Uuid::new_v4();
    let picked: ModelId = "openai/gpt-5.5".parse().unwrap();
    let mut before = root(id, "code");
    miso_core::types::apply_model(&mut before, picked.clone());
    let (mut store, wire) = store(before);
    // A root with no turns has no log, so the Daemon opens a new one, under another id.
    let new = Uuid::new_v4();
    let mut after = root(new, "code");
    let configured = after.live().config().unwrap().effective_model();
    assert_ne!(configured, picked);
    miso_core::types::apply_model(&mut after, configured);
    wire.reconnects_with(Ok(snapshot(after)));

    drop_connection(&mut store, &wire);

    let asked: Vec<_> = wire
        .sent()
        .into_iter()
        .filter_map(|message| match message.call {
            ClientCall::Request(request) => Some((request.session_id, request.action)),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [(new, Action::SetModel(picked))]);
}

#[test]
fn a_store_refused_as_too_old_asks_for_no_reload() {
    let (mut store, wire) = store(root(Uuid::new_v4(), "code"));
    wire.refuses_as_too_old();
    drop_connection(&mut store, &wire);
    let sent = wire.sent().len();

    let state = ConfigState::for_test(Default::default(), "/c".as_ref());
    let config = miso_core::config::LoadedConfig {
        config: Config::default(),
        saved: (*state.saved).clone(),
        env_locks: Default::default(),
        warnings: Vec::new(),
    };

    assert!(!store.remote.reload(config, Default::default()));
    assert_eq!(wire.sent().len(), sent);
    assert_eq!(
        store.take_notice(),
        Some(TurnSummary::Error(
            "could not reload: the daemon is not reachable".into()
        ))
    );
}

#[test]
fn a_prompt_the_drop_left_unanswered_is_in_doubt_until_another_is_sent() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "code"));
    let sent = store.submit("hi".into(), SubmissionSource::Picker).unwrap();
    assert!(!store.prompt_in_doubt());
    wire.reconnects_with(Ok(snapshot(root(id, "code"))));

    drop_connection(&mut store, &wire);
    assert!(store.prompt_in_doubt());

    store.settle(sent);
    store
        .submit("again".into(), SubmissionSource::Picker)
        .unwrap();
    assert!(!store.prompt_in_doubt());
}

#[test]
fn a_refusal_as_too_old_waits_for_the_runtime_to_give_up() {
    let (mut store, wire) = store(root(Uuid::new_v4(), "code"));
    wire.refuses_as_too_old();

    drop_connection(&mut store, &wire);

    assert_eq!(store.take_reached(), Some(Reached::Refused));
    assert!(!store.is_closed());
    assert!(
        store
            .submit("hi".into(), SubmissionSource::Picker)
            .is_none()
    );

    store.give_up();
    store.pin_root();

    assert!(store.is_closed());
    let error = store.root().unwrap().live().error().unwrap().to_string();
    assert!(error.contains("too old"), "{error}");
    assert!(agent_gone(store.state()));
}

// ---- a wake, after the user stopped the Daemon

fn stop_daemon(store: &mut AgentStore, wire: &FakeConnection) {
    wire.arrive(Inbound::Message(ServerMessage::DaemonStopped));
    store.drain_inbound();
    store.pin_root();
}

/// Sends "hi", and says whether it went out.
fn send(store: &mut AgentStore) -> bool {
    store
        .submit("hi".into(), SubmissionSource::Picker)
        .is_some()
}

fn is_prompt(action: &Action) -> bool {
    matches!(action, Action::SubmitComposer { text, .. } if text == "hi")
}

#[test]
fn a_wake_asks_for_the_mode_before_it_sends_the_prompt() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    stop_daemon(&mut store, &wire);
    wire.wakes_with(Ok(snapshot(root(id, "code"))));

    assert!(send(&mut store));

    let sent = actions(wire.sent());
    assert_eq!(sent[0], Action::SetMode("plan".into()));
    assert!(is_prompt(&sent[1]), "{sent:?}");
    assert_eq!(sent.len(), 2);
    assert!(!store.is_stopped());
}

#[test]
fn a_wake_gives_a_session_with_no_turns_its_model_back() {
    let picked: ModelId = "openai/gpt-5.5".parse().unwrap();
    let mut before = root(Uuid::new_v4(), "code");
    miso_core::types::apply_model(&mut before, picked.clone());
    let (mut store, wire) = store(before);
    stop_daemon(&mut store, &wire);
    let new = Uuid::new_v4();
    let mut after = root(new, "code");
    let configured = after.live().config().unwrap().effective_model();
    miso_core::types::apply_model(&mut after, configured);
    wire.wakes_with(Ok(snapshot(after)));

    assert!(send(&mut store));

    let sent = actions(wire.sent());
    assert_eq!(sent[0], Action::SetModel(picked));
    assert!(is_prompt(&sent[1]), "{sent:?}");
    store.pin_root();
    assert_eq!(store.root().unwrap().id(), new);
}

#[test]
fn a_pick_refused_while_stopped_does_not_replace_what_a_wake_restores() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    stop_daemon(&mut store, &wire);
    store.set_mode("review".into());
    wire.wakes_with(Ok(snapshot(root(id, "code"))));

    assert!(send(&mut store));

    assert_eq!(actions(wire.sent())[0], Action::SetMode("plan".into()));
}

#[test]
fn a_wake_that_failed_still_restores_the_mode_on_the_next_try() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    wire.reconnects_with(Ok(snapshot(root(id, "code"))));
    drop_connection(&mut store, &wire);
    stop_daemon(&mut store, &wire);
    let before = wire.sent().len();
    wire.wakes_with(Err("no".into()));
    assert!(!send(&mut store));
    wire.wakes_with(Ok(snapshot(root(id, "code"))));

    assert!(send(&mut store));

    let sent = actions(wire.sent().split_off(before));
    assert_eq!(sent[0], Action::SetMode("plan".into()));
    assert!(is_prompt(&sent[1]), "{sent:?}");
}

#[test]
fn a_wake_reports_the_version_it_reached() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "code"));
    stop_daemon(&mut store, &wire);
    assert_eq!(store.take_reached(), None);
    let daemon = Version::parse("0.3.0+abc").unwrap();
    wire.wakes_with_version(Ok(snapshot(root(id, "code"))), daemon.clone());

    assert!(send(&mut store));

    assert_eq!(store.take_reached(), Some(Reached::Daemon(daemon)));
}

#[test]
fn a_wake_refused_as_too_old_is_reported_and_stays_stopped() {
    let id = Uuid::new_v4();
    let (mut store, wire) = store(root(id, "plan"));
    stop_daemon(&mut store, &wire);
    wire.refuses_wake_as_too_old();

    assert!(!send(&mut store));
    assert_eq!(store.take_reached(), Some(Reached::Refused));
    // The Runtime has no newer binary to relaunch onto.
    store.give_up();

    assert!(store.is_stopped());
    assert!(!store.is_closed());
    wire.wakes_with(Ok(snapshot(root(id, "code"))));
    assert!(send(&mut store), "a later prompt tries again");
}

#[test]
fn a_prompt_the_stop_left_unanswered_is_in_doubt() {
    let (mut store, wire) = store(root(Uuid::new_v4(), "code"));
    assert!(send(&mut store));

    stop_daemon(&mut store, &wire);

    assert!(store.prompt_in_doubt());
}
