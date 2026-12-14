//! The Program Status the Runtime reports to its terminal: once per change, cleared last on exit.

use super::*;
use crate::ui::realm::herdr_status::ProgramStatus;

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
