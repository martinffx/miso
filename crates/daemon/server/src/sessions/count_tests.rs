//! How many live roots a deliberate stop counts as unfinished: the ones loading would carry on.

use super::tests::submit;
use super::*;
use crate::test_support::{
    Fixture, Gate, Script, answered, child_running, eventually, instant, snapshot, unload,
    until_session,
};
use miso_core::protocol::Reply;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The unfinished count of `fixture`'s live roots, as a deliberate stop samples it.
fn unfinished(fixture: &Fixture) -> usize {
    fixture.registry.unfinished_sessions()
}

/// Waits until `fixture` counts `wanted` unfinished roots.
async fn counted(fixture: &Fixture, wanted: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while unfinished(fixture) != wanted {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the count reaches {wanted}, not {}", unfinished(fixture)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turnless_root_is_not_counted() {
    let f = Fixture::new(instant("answer")).await;
    let root = f.open_root(OpenStart::New).await;
    assert!(snapshot(&root).await.turns().is_empty());

    assert_eq!(unfinished(&f), 0, "a root with no turn has no work");

    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_root_with_an_answered_turn_is_not_counted() {
    let f = Fixture::new(instant("answer")).await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "hello").await;
    until_session(&root, |session| answered(session, "answer")).await;

    assert_eq!(unfinished(&f), 0, "an idle root has no work to carry on");

    drop(root);
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_whose_turn_is_executing_is_counted_once_however_many_clients_hold_it() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::HeldTurn(gate.clone())).await;
    let first = f.open_root(OpenStart::New).await;
    let id = first.session_id();
    submit(&first, "hello").await;
    // A second Client joins the same root: one root, two seats.
    let second = f.open_root(OpenStart::Resume { id }).await;
    assert_eq!(f.roots(), [id], "one root, two seats");

    counted(&f, 1).await;
    assert_eq!(
        unfinished(&f),
        1,
        "the root is counted once, not once a Client"
    );

    drop((first, second));
    gate.open();
    f.settle().await;
}

/// A call parked on the user's approval is not executing: loading the root asks again rather than
/// carrying work on, so the root is not counted.
#[tokio::test(flavor = "multi_thread")]
async fn a_root_parked_on_an_approval_is_not_counted() {
    let f = Fixture::new(Script::ShellCall).await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "run it").await;
    let session = until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;
    assert!(session.is_parked(), "{:?}", session.turns());

    assert_eq!(
        unfinished(&f),
        0,
        "a root waiting for the user has nothing to carry on"
    );

    drop(root);
    f.settle().await;
}

/// `miso restart` counts a root that has dropped its history as it counts it loaded.
#[tokio::test]
async fn an_unloaded_root_parked_on_an_approval_is_not_counted() {
    let f = Fixture::new(Script::ShellCall).await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "run it").await;
    until_session(&root, |session| !session.awaiting_approvals().is_empty()).await;

    unload(&root).await;

    assert_eq!(unfinished(&f), 0);

    drop(root);
    f.settle().await;
}

/// A root whose own turn is answered, with a Subagent still working, is counted: loading the root
/// carries the Subagent's work on.
#[tokio::test(flavor = "multi_thread")]
async fn a_root_with_only_subagent_work_is_counted() {
    let f = Fixture::new(Script::BackgroundChild {
        child: Duration::from_secs(2),
        continuation: Duration::ZERO,
    })
    .await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "delegate").await;
    // The root's own turn is answered, and its child is still working.
    until_session(&root, |session| answered(session, "root answer")).await;
    let session = snapshot(&root).await;
    assert!(
        !session.is_in_flight(),
        "the root's own turn is done: {:?}",
        session.turns()
    );
    assert!(child_running(&root), "the child is still running");

    counted(&f, 1).await;

    drop(root);
    f.settle().await;
}

/// The count reads the registry's live roots, so a root with no Client left that is still working
/// is counted once, and a Client's seat changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_live_root_with_no_client_is_counted_too() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::HeldTurn(gate.clone())).await;
    let root = f.open_root(OpenStart::New).await;
    submit(&root, "hello").await;
    counted(&f, 1).await;

    drop(root);
    // The work in flight holds the root live with no Client attached.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.roots().len(), 1, "the root is still live");
    assert_eq!(unfinished(&f), 1, "the live root is counted");

    gate.open();
    f.settle().await;
}

/// Two roots, each with work: each counts once.
#[tokio::test(flavor = "multi_thread")]
async fn two_working_roots_are_counted_twice() {
    let gate = Gate::closed();
    let f = Fixture::new(Script::HeldTurn(gate.clone())).await;
    let first = f.open_root(OpenStart::New).await;
    submit(&first, "one").await;
    let second = f.open_root(OpenStart::New).await;
    assert_ne!(first.session_id(), second.session_id());
    submit(&second, "two").await;

    counted(&f, 2).await;

    drop((first, second));
    gate.open();
    f.settle().await;
}

/// A count that reads a root's feed never waits on the root's loop, so counting leaves no trace:
/// the roots go on, and the count of a registry with no root is none.
#[tokio::test(flavor = "multi_thread")]
async fn counting_changes_nothing() {
    let f = Fixture::new(instant("answer")).await;
    assert_eq!(unfinished(&f), 0, "no root is live");

    let root = f.open_root(OpenStart::New).await;
    let counted = AtomicUsize::new(0);
    for _ in 0..10 {
        counted.fetch_add(unfinished(&f), Ordering::SeqCst);
    }
    assert_eq!(counted.load(Ordering::SeqCst), 0, "the root stays idle");
    // The root is untouched: it still answers.
    assert!(matches!(
        submit(&root, "hello").await,
        Reply::Accepted { .. }
    ));
    eventually("the root goes idle", || unfinished(&f) == 0).await;

    drop(root);
    f.settle().await;
}
