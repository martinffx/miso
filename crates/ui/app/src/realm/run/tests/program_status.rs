//! The Program Status the Runtime reports to its terminal: once per change, cleared last on exit.

use super::*;
use crate::realm::herdr_status::ProgramStatus;
use miso_core::types::{RunOutcome, apply_certain_decider, apply_decider};

fn statuses(h: &UiHarness) -> Vec<ProgramStatus> {
    h.model.terminal.as_ref().unwrap().statuses.clone()
}

fn active_session() -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(Turn::User(UserTurn::for_test(
            uuid::Uuid::new_v4(),
            timestamp(),
            &["hi"],
            UserTurnStatus::Pending,
        )));
    session
}

#[test]
fn the_first_frame_reports_idle_once_and_later_frames_add_nothing() {
    let mut h = UiHarness::new();

    h.frame();
    h.frame();
    h.frame();

    assert_eq!(statuses(&h), vec![ProgramStatus::Idle]);
}

#[test]
fn an_active_turn_reports_working_and_settling_returns_to_idle() {
    let mut h = UiHarness::new();
    h.frame();

    let session = active_session();
    h.root(session.clone());
    h.frame();
    h.frame();
    assert_eq!(
        statuses(&h),
        vec![ProgramStatus::Idle, ProgramStatus::Working]
    );

    h.root(Session::default());
    h.frame();
    assert_eq!(
        statuses(&h),
        vec![
            ProgramStatus::Idle,
            ProgramStatus::Working,
            ProgramStatus::Idle
        ]
    );
}

#[test]
fn a_pending_approval_reports_blocked_until_it_clears() {
    let mut h = UiHarness::new();
    let id = h.root(Session::default());
    h.frame();

    h.waiting(
        id,
        vec![simple_call(uuid::Uuid::new_v4(), "Run shell command")],
    );
    h.frame();
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Blocked));

    h.clear_waiting(id);
    h.frame();
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Idle));
}

/// An idle main with one running Subagent per name.
fn with_running_agents(names: &[&str]) -> (UiHarness, Vec<uuid::Uuid>) {
    let mut h = UiHarness::new();
    let root = Session::default();
    let root_id = h.root(root.clone());
    let ids = names
        .iter()
        .map(|name| h.child(root_id, viewport_child(&root, name)))
        .collect();
    h.frame();
    (h, ids)
}

fn complete(child: &mut Session) {
    apply_decider(child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
}

fn finish(h: &mut UiHarness, id: uuid::Uuid) {
    h.update_child(id, complete);
    h.frame();
}

#[test]
fn an_idle_main_reports_working_until_its_last_subagent_ends() {
    let (mut h, ids) = with_running_agents(&["Alpha", "Beta"]);
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Working));

    finish(&mut h, ids[0]);
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Working));

    finish(&mut h, ids[1]);
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Idle));
}

#[test]
fn a_subagent_waiting_for_approval_reports_blocked_then_working() {
    let (mut h, ids) = with_running_agents(&["Alpha"]);

    h.waiting(
        ids[0],
        vec![simple_call(uuid::Uuid::new_v4(), "Run shell command")],
    );
    h.frame();
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Blocked));

    h.clear_waiting(ids[0]);
    h.frame();
    assert_eq!(statuses(&h).last(), Some(&ProgramStatus::Working));
}

#[test]
fn a_result_on_its_way_to_the_model_reports_working() {
    let mut h = UiHarness::new();
    let mut root = Session::default();
    let mut child = viewport_child(&root, "Alpha");
    complete(&mut child);
    let mut after = |change: &dyn Fn(&mut Session)| {
        change(&mut root);
        h.root(root.clone());
        h.frame();
        statuses(&h).last().copied()
    };

    // Nothing retries a Pending result whose delivery failed, so it is no work.
    let pending = after(&|root| {
        assert!(apply_certain_decider(root, |s| s.import_child_result(&child)));
    });
    assert_eq!(pending, Some(ProgramStatus::Idle));
    let submitting = after(&|root| {
        apply_certain_decider(root, |s| s.select_child_results(true));
    });
    assert_eq!(submitting, Some(ProgramStatus::Working));
    let accepted = after(&|root| {
        apply_certain_decider(root, Session::accept_child_results);
    });
    assert_eq!(accepted, Some(ProgramStatus::Idle));
}

#[test]
fn restoring_the_terminal_clears_the_status_last() {
    let mut h = UiHarness::new();
    h.frame();

    h.model.restore_terminal().unwrap();

    let terminal = h.model.terminal.as_ref().unwrap();
    assert_eq!(
        terminal.statuses,
        vec![ProgramStatus::Idle, ProgramStatus::Clear]
    );
    assert!(terminal.restored);
}
