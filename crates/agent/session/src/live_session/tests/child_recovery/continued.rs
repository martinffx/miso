//! Reopening a root whose Subagents hold open Assignments: which stay open to be continued, and
//! how the others settle.

use super::*;
use miso_core::types::{InterruptCause, ResultDeliveryState, RunOutcome, UserTurnStatus};

const QUESTION: &str = r#"{"questions":[{"header":"Scope","question":"Which?","options":[{"label":"A","description":"a"},{"label":"B","description":"b"}]}]}"#;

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
    let question = apply_decider(&mut child, |s| {
        s.append_provider_tool_call("item", "call", "question", QUESTION)
    })
    .unwrap();
    apply_decider(&mut child, |s| s.ask_provider_question(question)).unwrap();
    apply_certain_decider(&mut child, |s| s.await_tool_response());
    assert!(child.is_parked());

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
fn a_subagent_of_a_stopped_root_does_not_send_its_accepted_message_again() {
    let (mut root, mut child) = root_and_child();
    apply_certain_decider(&mut root, Session::record_stop);
    let id = apply_decider(&mut child, |s| {
        s.create_pending_user_turn(UserMessage::new("go"))
    })
    .unwrap();
    apply_decider(&mut child, |s| s.mark_user_turn_ready(id)).unwrap();
    apply_certain_decider(&mut child, |s| s.select_ready_user_turns());
    apply_decider(&mut child, |s| s.mark_submitting_user_turns_done(&[id])).unwrap();

    let (_, child) = reopened(&root, &child);

    assert_eq!(child.user_turn(id).unwrap().status(), UserTurnStatus::Done);
    let answer = child.turns().last().and_then(|turn| turn.as_assistant());
    assert_eq!(
        answer.and_then(|turn| turn.interrupt_cause()),
        Some(InterruptCause::UserStop)
    );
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

#[test]
fn a_command_cut_off_in_a_later_assignment_settles_interrupted_and_main_answers_it() {
    let (root, mut child) = root_and_child();
    apply_start_assistant_turn(&mut child).unwrap();
    apply_decider(&mut child, |s| s.finalize_assistant_turn()).unwrap();
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: String::new(),
        })
    })
    .unwrap();
    apply_decider(&mut child, |s| s.open_assignment()).unwrap();
    apply_certain_decider(&mut child, |s| s.begin_user_shell_call("touch marker"));

    let (root, child) = reopened(&root, &child);

    assert!(matches!(
        outcome(&child),
        Some(RunOutcome::Interrupted { .. })
    ));
    assert_eq!(deliveries(&root), [ResultDeliveryState::Submitting]);
}

#[test]
fn a_message_a_subagent_was_loading_stays_with_it_and_its_assignment_open() {
    let (root, mut child) = root_and_child();
    let id = apply_decider(&mut child, |s| {
        s.create_pending_user_turn(UserMessage::new("see @notes.txt"))
    })
    .unwrap();
    apply_decider(&mut child, |s| s.start_user_turn_materialization(id)).unwrap();

    let (_, child) = reopened(&root, &child);

    assert_eq!(outcome(&child), None);
    assert_eq!(
        child.user_turn(id).map(|turn| turn.status()),
        Some(miso_core::types::UserTurnStatus::Materializing)
    );
    assert!(child.pending_restorations().is_empty());
}
