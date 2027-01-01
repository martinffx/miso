//! What the Activity Row says about a turn that a restart of Miso cut off.

use super::*;
use miso_core::types::{Excerpt, Session};
use miso_core::types::{apply_certain_decider, apply_decider};
use miso_ui_store::turn::HeldTurn;

const GIVEN_UP: &str = "Stopped after 5 restarts without progress.";

/// `session` with a turn that restarts cut off `times` in a row.
fn cut_off(session: &mut Session, times: u32) {
    apply_start_assistant_turn(session).unwrap();
    for _ in 0..times {
        apply_certain_decider(session, |s| s.recover_cut_off_work());
    }
}

/// The rows `row` asks for and draws at `width`, without the blank one above them.
fn rows(row: &mut ActivityRow, width: u16) -> Vec<String> {
    let height = row.desired_height(width);
    if height == 0 {
        return Vec::new();
    }
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| row.view(frame, frame.area()))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (1..height)
        .map(|y| {
            let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
            line.trim_end().to_string()
        })
        .collect()
}

/// A row over a Viewed Agent whose Session is `change` applied to a new Subagent's.
fn over_viewed(change: impl FnOnce(&mut Session)) -> ActivityRow {
    let mut fixture = LiveFixture::new();
    let mut store = fixture.store();
    let mut child = child_with_outcome(fixture.live.session(), "general", None);
    change(&mut child);
    let id = child.id();
    publish_child(&mut fixture, &mut store, child);
    let ui = Shared::new(UiStore::default());
    ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
    ActivityRow::new(Shared::new(store), ui, Shared::default())
}

#[test]
fn a_continued_turn_says_so_on_the_working_row() {
    let (main, ..) = over_root(|root| cut_off(root, 1));
    let viewed = over_viewed(|child| cut_off(child, 1));
    for mut row in [main, viewed] {
        assert_eq!(
            rows(&mut row, 60),
            ["⠋ working... · Continued after a restart"]
        );
        // The end of the line is what a narrow terminal cuts.
        assert_eq!(rows(&mut row, 24), ["⠋ working... · Continued"]);
    }
}

#[test]
fn a_given_up_turn_says_how_many_restarts_stopped_it() {
    let (main, ..) = over_root(|root| cut_off(root, 5));
    let viewed = over_viewed(|child| cut_off(child, 5));
    for mut row in [main, viewed] {
        assert_eq!(rows(&mut row, 60), [format!("   ■  {GIVEN_UP}")]);
        assert_eq!(
            rows(&mut row, 30),
            ["   ■  Stopped after 5 restarts", "      without progress.",]
        );
    }
}

#[test]
fn the_continued_text_goes_when_the_turn_ends() {
    let (mut row, _ui, mut fixture) = over_root(|root| cut_off(root, 1));
    assert_eq!(
        rows(&mut row, 60),
        ["⠋ working... · Continued after a restart"]
    );
    fixture.edit(|root| {
        apply_certain_decider(root, |s| s.resume_assistant_continuation());
        apply_decider(root, |s| s.finalize_assistant_turn()).unwrap();
    });
    {
        let mut store = row.agent.borrow_mut();
        store.drain_inbound();
        store.pin_root();
    }
    assert_eq!(rows(&mut row, 60), Vec::<String>::new());
}

#[test]
fn an_unchanged_session_leaves_the_text_the_same() {
    for times in [1, 5] {
        let (mut row, ..) = over_root(|root| cut_off(root, times));
        let first = row.current_text();
        assert!(Arc::ptr_eq(&row.current_text(), &first));
    }
}

#[test]
fn an_interruption_the_user_asked_for_still_reads_interrupted() {
    let (mut row, ui, _fixture) = over_root(|root| cut_off(root, 5));
    ui.borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
            None,
        )))));
    assert_eq!(rows(&mut row, 60), ["   ■  interrupted"]);
}

#[test]
fn an_error_or_a_notice_wins_over_the_given_up_text() {
    for (turn, expected) in [
        (TurnSummary::Error("boom".into()), "   ✗  error: boom"),
        (TurnSummary::Notice("Reloaded".into()), "Reloaded"),
    ] {
        let (mut row, ui, _fixture) = over_root(|root| cut_off(root, 5));
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Notice(Some(turn))));
        assert_eq!(rows(&mut row, 60), [expected]);
    }
}

#[test]
fn a_cancelled_turn_is_not_given_up() {
    let (mut row, ..) = over_root(|root| {
        cut_off(root, 1);
        apply_certain_decider(root, |s| s.record_stop());
        apply_certain_decider(root, |s| {
            s.interrupt_assistant_turn(InterruptCause::Restart)
        });
    });
    assert_eq!(rows(&mut row, 60), ["   ■  interrupted"]);
}

#[test]
fn a_waiting_prompt_keeps_the_continued_text_off_the_row() {
    use miso_ui_store::test_support::approving;
    // Recovering a parked turn counts no cut-off, so the count comes from an earlier one.
    let mut session = Session::default();
    cut_off(&mut session, 1);
    let (mut asking, _) = approving(1);
    let turn = asking.turns_mut_for_test().pop().unwrap();
    session.turns_mut_for_test().clear();
    session.turns_mut_for_test().push(turn);
    let mut live = LiveFixture::new();
    session.set_id_for_test(live.live.session().id());
    let mut store = live.store();
    live.edit(|root| *root = session);
    store.drain_inbound();
    store.pin_root();
    store.observe_prompts();
    assert!(matches!(
        store.root().map(Excerpt::continuation),
        Some(miso_core::types::Continuation::Allowed { cut_offs: 1.. })
    ));
    let mut row = ActivityRow::new(
        Shared::new(store),
        Shared::new(UiStore::default()),
        Shared::default(),
    );
    assert_eq!(rows(&mut row, 60), Vec::<String>::new());
}
