//! A deliberate stop and the Subagents loaded on demand: looking at one is not something the user
//! sends, so it wakes nothing and says why it could not load, and none is left loading.

use super::*;
use crate::agent::{DAEMON_STOPPED_REFUSAL, History, child};
use crate::test_support::child_with_outcome;
use miso_client::{ChildSnapshot, ListedSubagent, RpcError, ServerError};
use miso_core::types::RunOutcome;

fn finished(root: &Session) -> Session {
    child_with_outcome(
        root,
        "general",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    )
}

/// `root` listing `children`, with none of their Sessions.
fn listing(root: &Session, children: &[&Session]) -> Snapshot {
    Snapshot {
        subagents: children
            .iter()
            .map(|child| ListedSubagent::of(child).expect("a Subagent"))
            .collect(),
        ..snapshot(root.clone())
    }
}

/// A store attached to `root`, on a Daemon that holds the Sessions of `children`.
fn attached(root: &Session, children: &[&Session]) -> (AgentStore, FakeConnection) {
    let wire = FakeConnection::default();
    for child in children {
        let reply = ChildSnapshot::of(child.id(), 1, (*child).clone(), child.live());
        wire.holding_subagent(reply);
    }
    let store = AgentStore::remote(Box::new(wire.clone()), open(), listing(root, children));
    (store, wire)
}

fn frame(store: &mut AgentStore) {
    store.drain_inbound();
    store.drain_inbound();
    store.pin_root();
    store.observe_children();
    store.observe_listing();
}

fn stop(store: &mut AgentStore, wire: &FakeConnection) {
    wire.arrive(Inbound::Message(ServerMessage::DaemonStopped));
    frame(store);
    assert!(store.is_stopped());
}

fn history(store: &AgentStore, id: Uuid) -> History {
    child(store.state(), id).expect("listed").history().clone()
}

fn asked(wire: &FakeConnection) -> usize {
    wire.sent()
        .iter()
        .filter(|message| matches!(message.call, ClientCall::Subagent(_)))
        .count()
}

fn assert_refused(store: &AgentStore, id: Uuid) {
    match history(store, id) {
        History::Failed(reason) => assert_eq!(&*reason, DAEMON_STOPPED_REFUSAL),
        other => panic!("expected the stop's refusal, got {other:?}"),
    }
}

fn written_for(agent: Uuid) -> SubmissionSource {
    SubmissionSource::Composer {
        draft: "go on".into(),
        kind: crate::composer::DraftKind::Prompt,
        agent: Some(agent),
    }
}

#[test]
fn looking_at_a_subagent_while_stopped_wakes_nothing_and_says_why() {
    let root = Session::default();
    let (viewed, chosen) = (finished(&root), finished(&root));
    let (mut store, wire) = attached(&root, &[&viewed, &chosen]);
    stop(&mut store, &wire);

    store.view_subagent(Some(viewed.id()));
    store.choose_subagent(Some(chosen.id()));
    frame(&mut store);

    assert!(wire.woken().is_empty() && wire.reopened().is_empty());
    assert_eq!(asked(&wire), 0);
    assert_refused(&store, viewed.id());
    assert_refused(&store, chosen.id());

    // The user sends something, and the wake's Snapshot asks for what is looked at.
    wire.wakes_with(Ok(listing(&root, &[&viewed, &chosen])));
    assert!(
        store
            .submit("hello".into(), SubmissionSource::Picker)
            .is_some()
    );
    frame(&mut store);

    assert!(matches!(history(&store, viewed.id()), History::Loaded(_)));
    assert!(matches!(history(&store, chosen.id()), History::Loaded(_)));
}

#[test]
fn a_subagent_still_loading_at_a_stop_does_not_stay_loading() {
    let root = Session::default();
    let done = finished(&root);
    let (mut store, wire) = attached(&root, &[&done]);
    wire.withholding_subagents();
    store.view_subagent(Some(done.id()));
    frame(&mut store);
    assert!(matches!(history(&store, done.id()), History::Loading));

    stop(&mut store, &wire);

    assert_refused(&store, done.id());
}

#[test]
fn a_subagent_loading_when_the_daemon_cannot_be_reached_again_does_not_stay_loading() {
    let root = Session::default();
    let done = finished(&root);
    let (mut store, wire) = attached(&root, &[&done]);
    wire.withholding_subagents();
    store.view_subagent(Some(done.id()));

    // No reconnect is queued, so connecting again fails.
    wire.arrive(Inbound::Disconnected(None));
    frame(&mut store);

    assert!(store.is_closed());
    assert!(matches!(history(&store, done.id()), History::Failed(_)));
}

#[test]
fn a_subagent_loading_when_the_connection_drops_is_asked_for_again() {
    let root = Session::default();
    let done = finished(&root);
    let (mut store, wire) = attached(&root, &[&done]);
    wire.withholding_subagents();
    store.view_subagent(Some(done.id()));

    wire.reconnects_with(Ok(listing(&root, &[&done])));
    wire.arrive(Inbound::Disconnected(None));
    frame(&mut store);

    assert_eq!(asked(&wire), 2);
    assert!(matches!(history(&store, done.id()), History::Loading));
}

/// The asks a wake's Snapshot makes are not the submission: one that drops after them still
/// leaves the Daemon stopped, so no reconnect starts one the user did not ask for.
#[test]
fn asking_for_subagents_does_not_settle_a_wake() {
    let root = Session::default();
    let running = child_with_outcome(&root, "general", None);
    let (mut store, wire) = attached(&root, &[&running]);
    frame(&mut store);
    stop(&mut store, &wire);
    wire.wakes_with(Ok(listing(&root, &[&running])));
    // The ask goes out, and the connection drops before the message.
    wire.drops_writes_after(1);

    let sent = store.submit("hello".into(), SubmissionSource::Picker);
    wire.arrive(Inbound::Disconnected(None));
    frame(&mut store);

    assert!(sent.is_none());
    assert!(store.is_stopped());
    assert!(wire.reopened().is_empty(), "nothing reconnected");
}

#[test]
fn a_draft_for_a_listed_subagent_not_yet_loaded_goes_out_after_a_wake() {
    let root = Session::default();
    let done = finished(&root);
    let (mut store, wire) = attached(&root, &[&done]);
    stop(&mut store, &wire);
    wire.wakes_with(Ok(listing(&root, &[&done])));

    let sent = store.submit("go on".into(), written_for(done.id()));

    assert!(sent.is_some());
    let last = wire.sent().pop().expect("a call was sent");
    assert!(
        matches!(&last.call, ClientCall::Request(params) if params.session_id == done.id()),
        "{last:?}"
    );
}

/// Lags the root's feed and refuses the attach that follows, after `before_refusal`.
fn lose_at_attach(
    store: &mut AgentStore,
    wire: &FakeConnection,
    root: &Session,
    before_refusal: impl FnOnce(&mut AgentStore),
) {
    wire.arrive(updated(root.id(), Update::Lagged));
    frame(store);
    let attach = wire.sent().last().expect("an attach").id;
    before_refusal(store);
    wire.arrive(Inbound::Message(ServerMessage::error(
        Some(attach),
        RpcError::Server(ServerError::NotFound {
            message: "no log".into(),
        }),
    )));
    frame(store);
    assert!(store.is_closed());
}

#[test]
fn a_subagent_viewed_after_a_refused_attach_says_why_and_reaches_nothing() {
    let root = Session::default();
    let (during, after) = (finished(&root), finished(&root));
    let (mut store, wire) = attached(&root, &[&during, &after]);

    lose_at_attach(&mut store, &wire, &root, |store| {
        store.choose_subagent(Some(during.id()));
    });
    let sent = wire.sent().len();
    store.view_subagent(Some(after.id()));
    frame(&mut store);

    for id in [during.id(), after.id()] {
        assert!(
            matches!(history(&store, id), History::Failed(_)),
            "{:?}",
            history(&store, id)
        );
    }
    assert_eq!(wire.sent().len(), sent);
    assert!(wire.woken().is_empty() && wire.reopened().is_empty());
}
