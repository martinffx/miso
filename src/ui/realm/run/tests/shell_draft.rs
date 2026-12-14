use super::*;
use crate::agent::protocol::Outcome;
use crate::ui::store::composer::DraftKind;
use tuirealm::event::{Key, KeyModifiers};

fn kind(model: &Runtime<FakeTerminal>) -> DraftKind {
    model.composer_store.borrow().draft_kind()
}

/// A Session whose assistant turn is streaming, so an interrupt would cancel it.
fn streaming() -> Session {
    let mut session = Session::default();
    crate::agent::types::apply_start_assistant_turn(&mut session).unwrap();
    session
}

#[test]
fn enter_sends_the_command_locks_the_composer_and_unlocks_on_acknowledgment() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "!git status");
    assert_eq!(kind(&model), DraftKind::Shell);
    assert_eq!(model.composer_text(), "git status");

    send_key(&mut model, Key::Enter);

    let Ok(Action::SubmitShell {
        submission_id,
        command,
    }) = rx.try_recv()
    else {
        panic!("Enter sends one SubmitShell");
    };
    assert_eq!(command, "git status");
    assert!(rx.try_recv().is_err(), "exactly one command");
    type_text(&mut model, "zz");
    assert_eq!(
        model.composer_text(),
        "git status",
        "locked until acknowledged"
    );

    accept(&mut model, &rx, submission_id, Outcome::UserTurn);

    assert_eq!(model.composer_text(), "");
    assert_eq!(
        kind(&model),
        DraftKind::Prompt,
        "a Shell Draft is not sticky"
    );
    send_key(&mut model, Key::Up);
    assert_eq!(
        model.composer_text(),
        "git status",
        "recalled as a Shell Draft"
    );
    assert_eq!(kind(&model), DraftKind::Shell);
}

#[test]
fn a_rejected_shell_submission_unlocks_and_keeps_the_shell_draft() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "!ls");
    send_key(&mut model, Key::Enter);
    let Ok(Action::SubmitShell { submission_id, .. }) = rx.try_recv() else {
        panic!("one SubmitShell");
    };

    model.reject_submission(
        &rx,
        submission_id,
        crate::agent::types::event::Rejection::NotIdle,
    );

    assert_eq!(model.composer_text(), "ls");
    assert_eq!(kind(&model), DraftKind::Shell);
    type_text(&mut model, "x");
    assert_eq!(model.composer_text(), "lsx");
}

#[test]
fn enter_on_an_empty_shell_draft_sends_nothing() {
    let (mut model, mut rx) = sink_model();
    type_text(&mut model, "!");
    assert_eq!(kind(&model), DraftKind::Shell);

    send_key(&mut model, Key::Enter);

    assert!(rx.try_recv().is_err());
    assert_eq!(kind(&model), DraftKind::Shell);
}

#[test]
fn the_first_esc_closes_a_shell_draft_and_the_next_interrupts_the_running_turn() {
    let mut harness = UiHarness::new();
    harness.root(streaming());
    for key in [Key::Esc, Key::Char('c')] {
        let modifiers = if key == Key::Esc {
            KeyModifiers::NONE
        } else {
            KeyModifiers::CONTROL
        };
        type_text(&mut harness.model, "!ls");

        harness.key_with_modifiers(key, modifiers);

        assert!(
            harness.commands().is_empty(),
            "{key:?}: nothing interrupted"
        );
        assert_eq!(kind(&harness.model), DraftKind::Prompt);
        assert_eq!(harness.model.composer_text(), "ls", "text kept as a prompt");

        harness.key_with_modifiers(key, modifiers);

        assert!(
            matches!(harness.commands().as_slice(), [Action::Cancel { .. }]),
            "{key:?}: the next press cancels the turn"
        );
        harness.model.composer_store.borrow_mut().clear();
        harness.root(streaming());
    }
}

#[test]
fn ctrl_c_on_an_empty_shell_draft_closes_it_and_does_not_arm_the_exit() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    type_text(&mut harness.model, "!");

    harness.ctrl_c();

    assert_eq!(kind(&harness.model), DraftKind::Prompt);
    assert!(!harness.frame().contains("Press ctrl+c again to exit"));

    harness.ctrl_c();

    assert!(harness.frame().contains("Press ctrl+c again to exit"));
    assert!(harness.commands().is_empty());
}

#[test]
fn backspace_on_an_empty_shell_draft_closes_it() {
    let (mut model, _rx) = sink_model();
    type_text(&mut model, "!");

    send_key(&mut model, Key::Backspace);

    assert_eq!(kind(&model), DraftKind::Prompt);
    assert_eq!(model.composer_text(), "");
}

#[test]
fn slash_and_at_open_no_picker_in_a_shell_draft() {
    let (mut model, _rx) = sink_model();
    type_text(&mut model, "!echo /@ ?");
    model.draw();

    assert_eq!(model.composer_text(), "echo /@ ?");
    assert_eq!(
        model.ui.borrow().select(crate::ui::store::ui::picker_open),
        None
    );
    assert_eq!(
        model.screen().keys,
        crate::ui::store::screen::Keys::Composer
    );
}
