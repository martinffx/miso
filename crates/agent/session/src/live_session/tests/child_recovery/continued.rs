//! Reopening a root whose Subagents hold open Assignments: which stay open to be continued, and
//! how the others settle.

use super::*;
use miso_core::types::{ResultDeliveryState, RunOutcome};

/// A root that answered in Code Mode, and a Subagent it launched there.
fn root_and_child() -> (Session, Session) {
    let mut root = finalized_session("root");
    apply_certain_decider(&mut root, |s| s.record_mode("code"));
    let mut child = delegated(Session::new(), root.id());
    apply_certain_decider(&mut child, |s| s.record_mode("code"));
    (root, child)
}

fn store_of(dir: &tempfile::TempDir, root: &Session, child: &Session) -> SessionStore {
    let store = SessionStore::for_test(dir.path().into(), project());
    seed_record(&store, &record_for(root.clone(), Utc::now()));
    seed_record(&store, &record_for(child.clone(), Utc::now()));
    store
}

/// The root and its Subagent once the root has been opened.
fn reopened(root: &Session, child: &Session) -> (Session, Session) {
    let dir = tempfile::tempdir().unwrap();
    let store = store_of(&dir, root, child);
    let live =
        LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root.id())).unwrap();
    let recovered = live.session().clone();
    drop(live);
    let child = store.read_child(root.id(), child.id()).unwrap().session;
    (recovered, child)
}

fn outcome(child: &Session) -> Option<&RunOutcome> {
    child.delegation().unwrap().outcome()
}

fn deliveries(root: &Session) -> Vec<ResultDeliveryState> {
    root.turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().delivery),
            _ => None,
        })
        .collect()
}

fn continues(root: &Session, child: &Session) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let store = store_of(&dir, root, child);
    let (_, target) =
        LiveSession::validate_startup(&store, StartupSessionMode::Resume(root.id())).unwrap();
    matches!(
        target.session,
        StartupSession::Stored {
            continues: true,
            ..
        }
    )
}

#[test]
fn a_cut_off_assignment_stays_open_and_opening_its_root_continues_it() {
    let (root, mut child) = root_and_child();
    assert!(continues(&root, &child));
    apply_start_assistant_turn(&mut child).unwrap();

    let (root, recovered) = reopened(&root, &child);

    assert_eq!(outcome(&recovered), None);
    assert_eq!(recovered.delegation().unwrap().assignment_number(), 0);
    assert!(deliveries(&root).is_empty());
}

#[test]
fn opening_a_root_with_a_parked_subagent_sets_it_going_too() {
    let (root, mut child) = root_and_child();
    apply_start_assistant_turn(&mut child).unwrap();
    apply_decider(&mut child, |s| {
        s.append_provider_tool_call("item", "call", "ask_user", "{}")
    })
    .unwrap();
    apply_certain_decider(&mut child, |s| s.await_tool_response());

    assert!(continues(&root, &child));
}

#[test]
fn a_stop_of_main_or_of_the_subagent_settles_it_cancelled() {
    for stop_main in [true, false] {
        let (mut root, mut child) = root_and_child();
        let stopped = if stop_main { &mut root } else { &mut child };
        apply_certain_decider(stopped, Session::record_stop);
        assert!(!continues(&root, &child));

        let (root, child) = reopened(&root, &child);

        assert!(
            matches!(outcome(&child), Some(RunOutcome::Cancelled { .. })),
            "{stop_main}"
        );
        assert_eq!(deliveries(&root), [ResultDeliveryState::Pending]);
    }
}

#[test]
fn a_subagent_of_a_log_without_a_mode_settles_interrupted_and_main_answers_it() {
    let (root, _) = root_and_child();
    let child = delegated(Session::new(), root.id());

    let (root, child) = reopened(&root, &child);

    assert!(matches!(
        outcome(&child),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert_eq!(deliveries(&root), [ResultDeliveryState::Submitting]);
}
