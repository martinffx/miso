//! A deliberate stop (`miso stop`) driven through the whole UI: the Activity Row keeps saying the
//! Daemon is stopped until the user sends something, a stale prompt does not hold the keys, and
//! Ctrl-C and `/exit` act locally without connecting.

use super::*;
use miso_client::{Inbound, ServerMessage};
use miso_ui_store::agent::remote::fake::FakeConnection;

/// The wire of a harness whose store is a Client over a `LiveFixture`.
fn wire(harness: &UiHarness) -> FakeConnection {
    harness
        .model
        .publisher
        .as_ref()
        .expect("the harness has a publisher")
        .wire
        .clone()
}

/// A harness over a fresh root Session, with the frames that seat it already drawn. Returns it
/// with the connections and calls made so far: seating a new root reconnects, and that belongs
/// to the setup, not to what the stop test measures.
fn seated() -> (UiHarness, usize, usize) {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.frame();
    let wire = wire(&harness);
    (harness, wire.sent().len(), wire.reopened().len())
}

/// The Daemon announced it is stopping (`miso stop`), and a frame has drawn it.
fn daemon_stopped(harness: &mut UiHarness) {
    wire(harness).arrive(Inbound::Message(ServerMessage::DaemonStopped));
    harness.frame();
    assert!(
        harness.model.agent.borrow().is_stopped(),
        "the store is stopped"
    );
}

/// Nothing connected again, nothing woke a Daemon, and nothing was sent since `baseline`: the
/// calls and connections `seated` counted.
fn assert_no_connection(harness: &UiHarness, baseline: (usize, usize), why: &str) {
    let wire = wire(harness);
    assert_eq!(wire.reopened().len(), baseline.1, "{why}: no reconnect");
    assert!(wire.woken().is_empty(), "{why}: no wake");
    assert_eq!(wire.sent().len(), baseline.0, "{why}: no call was sent");
    assert!(
        !wire
            .sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_))),
        "{why}: no shutdown was asked"
    );
}

#[test]
fn the_frame_keeps_saying_the_daemon_is_stopped_until_a_submission_wakes_it() {
    let (mut harness, _, _) = seated();
    assert!(!harness.last_frame().contains("daemon stopped"));

    daemon_stopped(&mut harness);
    assert!(
        harness.last_frame().contains("daemon stopped"),
        "{}",
        harness.last_frame()
    );
    // It is not a notice consumed by the next frame: a second frame says it too.
    harness.frame();
    assert!(
        harness.last_frame().contains("daemon stopped"),
        "{}",
        harness.last_frame()
    );

    // A submission wakes the Daemon, and the line goes with the wake.
    wire(&harness).wakes_with(Ok(miso_client::Snapshot::of(
        0,
        Session::default(),
        Vec::new(),
    )));
    type_text(&mut harness.model, "hello");
    send_key(&mut harness.model, tuirealm::event::Key::Enter);
    assert!(
        !harness.model.agent.borrow().is_stopped(),
        "the wake connected again"
    );
    harness.frame();
    assert!(
        !harness.last_frame().contains("daemon stopped"),
        "{}",
        harness.last_frame()
    );
    let sent = wire(&harness).sent();
    assert!(
        sent.iter()
            .any(|call| matches!(&call.call, miso_client::ClientCall::Request(_))),
        "the message went out after the wake"
    );
}

#[test]
fn a_stop_keeps_the_composer_draft() {
    let (mut harness, _, _) = seated();
    type_text(&mut harness.model, "kept text");
    harness.frame();

    daemon_stopped(&mut harness);

    assert_eq!(harness.model.composer_text(), "kept text");
    assert!(
        harness.last_frame().contains("kept text"),
        "{}",
        harness.last_frame()
    );
}

#[test]
fn a_stale_approval_prompt_does_not_hold_the_keys_after_a_stop() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting_child(vec![simple_call(item, "test")]);
    harness.frame();
    assert!(
        matches!(
            harness.model.screen().keys,
            miso_ui_store::screen::Keys::Prompt(_)
        ),
        "{:?}",
        harness.model.screen().keys
    );

    daemon_stopped(&mut harness);

    assert_eq!(
        harness.model.screen().keys,
        miso_ui_store::screen::Keys::Composer,
        "the Composer has the keys again"
    );
    // Typing reaches the Composer, not a dropped key on a suppressed prompt.
    type_text(&mut harness.model, "hi");
    assert_eq!(harness.model.composer_text(), "hi");
}

#[test]
fn ctrl_c_while_stopped_clears_the_draft_then_quits_without_cancelling() {
    let (mut harness, _, _) = seated();
    daemon_stopped(&mut harness);
    type_text(&mut harness.model, "draft");
    harness.frame();
    // The calls and connections made before any Ctrl-C: the drop the test compares against.
    let baseline = (wire(&harness).sent().len(), wire(&harness).reopened().len());

    harness.ctrl_c();
    assert_eq!(harness.model.composer_text(), "", "the draft is cleared");
    assert!(harness.commands().is_empty(), "no Cancel was sent");

    harness.ctrl_c();
    assert!(
        !harness.model.quit(),
        "the first press on an empty Composer arms exit"
    );
    harness.ctrl_c();
    assert!(harness.model.quit(), "the second press quits");
    assert_no_connection(&harness, baseline, "Ctrl-C while stopped");
}

#[test]
fn exit_while_stopped_quits_locally_and_never_connects() {
    let (mut harness, _, _) = seated();
    daemon_stopped(&mut harness);
    let baseline = (wire(&harness).sent().len(), wire(&harness).reopened().len());

    harness.model.submit_composer("/exit".into());

    assert!(harness.model.quit());
    assert_no_connection(&harness, baseline, "/exit while stopped");
}

#[test]
fn a_refused_action_while_stopped_says_so_and_wakes_nothing() {
    let (mut harness, _, _) = seated();
    daemon_stopped(&mut harness);
    let baseline = (wire(&harness).sent().len(), wire(&harness).reopened().len());

    harness.model.submit_composer("/yolo".into());
    harness.frame();

    assert_no_connection(&harness, baseline, "a refused action");
    assert!(
        harness.last_frame().contains("the daemon is stopped"),
        "{}",
        harness.last_frame()
    );
    assert_eq!(
        harness.model.composer_text(),
        "/yolo",
        "the draft is kept for a retry"
    );
}

/// A draft typed in a Subagent's view, sent after a stop: the wake opens a root that no longer
/// lists the Subagent. Nothing goes to main, the text is still the user's to reach, and the next
/// command behaves as it does while connected.
#[test]
fn a_subagent_draft_whose_subagent_is_gone_keeps_the_text_and_sends_nothing_to_main() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let child_id = harness.child(root_id, viewport_child(&root, "Reviewer"));
    harness.inspect_first_agent();
    harness.frame();
    assert_eq!(
        harness.model.composer_store.borrow().viewed(),
        Some(child_id),
        "the Subagent's view has the Composer"
    );
    // The user writes in the Subagent's view, then the Daemon is stopped.
    for ch in "hello".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    assert_eq!(harness.model.composer_text(), "hello");
    daemon_stopped(&mut harness);

    // A wake whose root no longer lists the Subagent: the draft has nowhere to go.
    // Only a root with turns has Subagents, so the wake resumes it under its own id.
    let mut woken = Session::new();
    woken.set_id_for_test(root_id);
    wire(&harness).wakes_with(Ok(miso_client::Snapshot::of(0, woken, Vec::new())));
    harness.key(tuirealm::event::Key::Enter);
    harness.frame();

    // Nothing went to main, and the refusal is a message rather than a stopped Daemon.
    let sent = wire(&harness).sent();
    assert!(
        !sent.iter().any(|call| matches!(
            &call.call,
            miso_client::ClientCall::Request(params)
                if matches!(&params.action, miso_core::protocol::Action::SubmitComposer { .. })
        )),
        "nothing was sent to main: {:?}",
        sent.iter()
            .map(|c| format!("{:?}", c.call))
            .collect::<Vec<_>>()
    );
    assert!(
        !harness.model.agent.borrow().is_stopped(),
        "the wake reached a Daemon"
    );
    assert!(
        harness.last_frame().contains("subagent is gone"),
        "{}",
        harness.last_frame()
    );
    // The text is still the user's: in its own Composer, and not in main's.
    let composer = harness.model.composer_store.clone();
    let mut composer = composer.borrow_mut();
    composer.view(Some(child_id));
    assert_eq!(composer.draft().to_string(), "hello");
    composer.view(None);
    assert_eq!(composer.draft().to_string(), "");
}
