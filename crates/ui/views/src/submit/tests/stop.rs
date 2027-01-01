//! Sending while the Daemon is stopped (`miso stop`): a submission wakes it and goes out once,
//! an action that needs a Daemon is refused with a short message and wakes nothing, and `/exit`
//! quits locally without connecting.

use super::*;
use miso_core::types::Session;
use miso_ui_store::agent::{DAEMON_STOPPED_REFUSAL, awaiting, stopped};
use miso_ui_store::test_support::ActionReceiver;
use miso_ui_store::ui::quit;

/// Types `text` and presses Enter: whether it went, and what was sent.
fn enter(stores: &Stores, rx: &mut ActionReceiver, text: &str) -> (bool, Vec<Action>) {
    stores
        .composer
        .borrow_mut()
        .edit(text, text.chars().count());
    let sent = send(stores, text);
    (sent, std::iter::from_fn(|| rx.try_recv().ok()).collect())
}

fn draft(stores: &Stores) -> String {
    stores.composer.borrow().draft().to_string()
}

/// A store the user stopped, and a wake that answers with an empty root: both the store and the
/// snapshot of the root the wake opened.
fn stopped_stores() -> (Stores, ActionReceiver, uuid::Uuid) {
    let (stores, rx) = stores();
    stores.stop();
    let fresh = Session::default();
    let fresh_id = fresh.id();
    stores
        .wire
        .wakes_with(Ok(miso_client::Snapshot::of(0, fresh, Vec::new())));
    (stores, rx, fresh_id)
}

fn activity_text(stores: &Stores) -> String {
    activity_props(&stores.agent, &stores.ui, &stores.turn).text()
}

#[test]
fn a_message_while_stopped_wakes_the_daemon_and_goes_out_once() {
    let (stores, mut rx, fresh) = stopped_stores();

    let (sent, actions) = enter(&stores, &mut rx, "hello");

    assert!(sent);
    assert_eq!(stores.wire.woken().len(), 1, "the wake came first");
    assert_eq!(
        actions,
        [Action::SubmitComposer {
            submission_id: awaiting(stores.agent.borrow().state()).unwrap().id,
            text: "hello".into()
        }]
    );
    assert!(awaiting(stores.agent.borrow().state()).is_some());
    assert_eq!(stores.agent.borrow().main_destination(), fresh);
    assert!(
        stopped(&stores.agent.borrow()).is_none(),
        "no longer stopped"
    );
    assert_eq!(draft(&stores), "hello", "the Agent has not accepted it yet");
}

#[test]
fn a_shell_draft_while_stopped_wakes_the_daemon_and_goes_out_once() {
    let (stores, mut rx, _fresh) = stopped_stores();

    let sent = send_shell(&stores, "ls -la");
    let actions: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();

    assert!(sent);
    assert_eq!(stores.wire.woken().len(), 1);
    assert!(
        matches!(actions.as_slice(), [Action::SubmitShell { command, .. }] if command == "ls -la"),
        "{actions:?}"
    );
}

#[test]
fn a_plan_task_while_stopped_wakes_before_its_mode_switch() {
    let (stores, mut rx, _fresh) = stopped_stores();

    let (sent, actions) = enter(&stores, &mut rx, "/plan do it");

    assert!(sent);
    assert_eq!(stores.wire.woken().len(), 1);
    assert!(
        matches!(actions.as_slice(), [Action::SetMode(mode), Action::SubmitComposer { text, .. }]
            if mode == "plan" && text == "do it"),
        "{actions:?}"
    );
}

#[test]
fn clear_while_stopped_is_a_submission_that_wakes_the_daemon() {
    let (stores, mut rx, _fresh) = stopped_stores();

    let (sent, actions) = enter(&stores, &mut rx, "/clear");

    assert!(sent);
    assert_eq!(stores.wire.woken().len(), 1);
    assert!(
        matches!(actions.as_slice(), [Action::SubmitComposer { text, .. }] if text == "/clear"),
        "{actions:?}"
    );
}

#[test]
fn a_refused_action_while_stopped_sends_nothing_wakes_nothing_and_says_so() {
    for text in ["/auto", "/yolo", "/plan", "/config", "/reload", "/restart"] {
        let (stores, mut rx) = stores();
        stores.stop();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(!sent, "{text}");
        assert!(actions.is_empty(), "{text}: {actions:?}");
        assert!(stores.wire.woken().is_empty(), "{text}: no wake");
        assert!(stores.wire.reopened().is_empty(), "{text}: no reconnect");
        assert_eq!(
            activity_text(&stores),
            format!("error: {DAEMON_STOPPED_REFUSAL}"),
            "{text}"
        );
        assert_eq!(draft(&stores), text, "{text}: the draft is kept");
    }
}

#[test]
fn local_built_ins_still_work_while_stopped_and_send_nothing() {
    for text in [
        "/help",
        "/theme",
        "/mode",
        "/agents",
        "/usage",
        "/permissions",
        "/mcp",
        "/trust",
    ] {
        let (stores, mut rx) = stores();
        stores.stop();

        let (sent, actions) = enter(&stores, &mut rx, text);

        assert!(sent, "{text}");
        assert!(actions.is_empty(), "{text}: {actions:?}");
        assert!(stores.wire.woken().is_empty(), "{text}: no wake");
        assert_eq!(draft(&stores), "", "{text}: the draft settled");
    }
}

#[test]
fn exit_while_stopped_quits_locally_and_never_connects() {
    let (stores, mut rx) = stores();
    stores.stop();

    let (sent, actions) = enter(&stores, &mut rx, "/exit");

    assert!(sent);
    assert!(actions.is_empty(), "{actions:?}");
    assert!(stores.ui.borrow().select(quit));
    assert!(stores.wire.woken().is_empty(), "no wake");
    assert!(stores.wire.reopened().is_empty(), "no reconnect");
    assert!(
        !stores
            .wire
            .sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_))),
        "no shutdown was asked of a Daemon that is stopped"
    );
    // The root the wake never opened is still the one the store follows.
    assert!(stores.agent.borrow().root().is_some());
}

#[test]
fn quit_while_stopped_quits_locally_and_never_connects() {
    let (stores, mut rx) = stores();
    stores.stop();

    let (_, actions) = enter(&stores, &mut rx, "/quit");

    assert!(actions.is_empty(), "{actions:?}");
    assert!(stores.ui.borrow().select(quit));
    assert!(stores.wire.woken().is_empty(), "no wake");
}

#[test]
fn exit_while_connected_is_unchanged() {
    let (stores, mut rx) = stores();

    let (sent, actions) = enter(&stores, &mut rx, "/exit");

    assert!(sent);
    assert!(actions.is_empty(), "{actions:?}");
    assert!(stores.ui.borrow().select(quit));
    assert!(
        stores
            .wire
            .sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_))),
        "the Daemon is still asked to shut down"
    );
}

#[test]
fn a_wake_that_fails_keeps_the_draft_and_says_why() {
    let (stores, mut rx) = stores();
    stores.stop();
    stores
        .wire
        .wakes_with(Err("the daemon would not start".into()));

    let (sent, actions) = enter(&stores, &mut rx, "hello");

    assert!(!sent);
    assert!(actions.is_empty(), "{actions:?}");
    assert!(awaiting(stores.agent.borrow().state()).is_none());
    assert!(stores.agent.borrow().is_stopped());
    assert_eq!(draft(&stores), "hello", "the draft is kept");
    assert!(
        activity_text(&stores).contains("could not start the daemon"),
        "{}",
        activity_text(&stores)
    );

    // The retry wakes a Daemon that answers, and the same text goes out once.
    stores.wire.wakes_with(Ok(miso_client::Snapshot::of(
        0,
        Session::default(),
        Vec::new(),
    )));
    let (sent, actions) = enter(&stores, &mut rx, "hello");
    assert!(sent);
    assert!(
        matches!(actions.as_slice(), [Action::SubmitComposer { text, .. }] if text == "hello"),
        "{actions:?}"
    );
}

/// A wake whose Subagent destination is gone leaves the Daemon reached: the refusal is a message,
/// not a stopped Daemon, so `/restart`, `/reload`, `/model` and `/exit` keep working.
#[test]
fn after_a_failed_subagent_destination_actions_behave_as_connected() {
    let (stores, mut rx) = stores();
    stores.stop();
    stores.wire.wakes_with(Ok(miso_client::Snapshot::of(
        0,
        Session::default(),
        Vec::new(),
    )));
    let gone = uuid::Uuid::new_v4();
    // Type in a Subagent's view whose Session the woken root no longer lists.
    stores.composer.borrow_mut().view(Some(gone));
    stores.composer.borrow_mut().edit("hello", 5);
    let sent = send_submission(
        &stores.agent,
        &stores.ui,
        &stores.turn,
        &stores.composer,
        "hello".into(),
        SubmissionSource::Composer {
            draft: "hello".into(),
            kind: miso_ui_store::composer::DraftKind::Prompt,
            agent: Some(gone),
        },
    );
    assert!(!sent);
    let actions: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(actions.is_empty(), "{actions:?}");
    assert!(
        !stores.agent.borrow().is_stopped(),
        "the Daemon was reached"
    );

    // `/restart` reaches the Daemon.
    stores.composer.borrow_mut().view(None);
    let (restarted, actions) = enter(&stores, &mut rx, "/restart");
    assert!(restarted, "/restart still works after the refusal");
    assert!(actions.is_empty(), "{actions:?}");
    assert!(
        stores
            .wire
            .sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_))),
        "the Daemon is asked to restart"
    );
    assert!(stores.agent.borrow().knows_destination(None));
}

/// `/exit` after such a wake still asks the Daemon to shut down: the refusal was a message, not a
/// stopped Daemon.
#[test]
fn exit_after_a_failed_subagent_destination_still_shuts_the_daemon_down() {
    let (stores, mut rx) = stores();
    stores.stop();
    stores.wire.wakes_with(Ok(miso_client::Snapshot::of(
        0,
        Session::default(),
        Vec::new(),
    )));
    let gone = uuid::Uuid::new_v4();
    let sent = stores.agent.borrow_mut().submit(
        "hello".into(),
        SubmissionSource::Composer {
            draft: "hello".into(),
            kind: miso_ui_store::composer::DraftKind::Prompt,
            agent: Some(gone),
        },
    );
    assert!(sent.is_none());
    let _ = std::iter::from_fn(|| rx.try_recv().ok()).count();

    let (exited, actions) = enter(&stores, &mut rx, "/exit");

    assert!(exited);
    assert!(actions.is_empty(), "{actions:?}");
    assert!(stores.ui.borrow().select(quit));
    assert!(
        stores
            .wire
            .sent()
            .iter()
            .any(|call| matches!(call.call, miso_client::ClientCall::Shutdown(_))),
        "the Daemon is asked to shut down"
    );
}
