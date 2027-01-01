//! Ctrl-C on a drawn root approval: it cancels its turn once, and while that Cancel has not
//! landed a further Ctrl-C reaches the Exit Confirmation. Esc, a child's approval and a question
//! never reach the Exit Confirmation.

use super::*;
use miso_core::types::{AssistantTurn, Turn, TurnStatus};
use miso_ui_store::turn::TurnAction;

impl Scene {
    /// The Interruption Hold names this ordinal, as a Ctrl-C that cancelled that turn sets it.
    fn holding(self, ordinal: usize) -> Self {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Hold(Some(ordinal))));
        self
    }

    /// The instant the Interrupter reads when it presses.
    fn press_now(&self) -> Instant {
        self.now + Duration::from_millis(10)
    }

    /// Whether the Exit Confirmation is open at the Interrupter's press instant.
    fn exit_armed(&self) -> bool {
        let now = self.press_now();
        self.ui
            .borrow()
            .select(|ui| exit_armed(ui, now, self.composer.borrow().draft()))
    }
}

#[test]
fn a_drawn_root_approval_cancels_once_then_reaches_the_exit_when_the_cancel_never_lands() {
    let mut scene = Scene::over(approving());

    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 1, "the first Ctrl-C cancels");
    assert!(
        scene.ui.borrow().select(|state| state.turn.hold.is_some()),
        "the cancel it sent is held"
    );
    assert!(!scene.exit_armed(), "the Exit Confirmation is not open yet");

    // The Cancel never lands: the prompt stays and the Session still shows active work.
    assert_eq!(scene.press(CtrlC, true), ArmExit);
    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 0, "no second Cancel is sent");
    assert!(
        !scene.ui.borrow().select(quit),
        "the window is open, not quit"
    );
    assert!(scene.exit_armed(), "the Exit Confirmation is open");

    scene.interrupter().press(CtrlC, true);
    assert!(scene.ui.borrow().select(quit), "the next Ctrl-C exits");
    assert_eq!(scene.requests().len(), 0, "still no Cancel");
}

#[test]
fn an_esc_on_a_drawn_approval_does_not_name_the_cancel_so_the_next_ctrl_c_cancels_again() {
    let mut scene = Scene::over(approving());

    scene.interrupter().press(Esc, true);
    assert_eq!(scene.requests().len(), 1, "Esc cancels");
    assert!(
        scene.ui.borrow().select(|state| state.turn.hold.is_none()),
        "Esc leaves no Interrupted hold"
    );
    assert!(!scene.exit_armed(), "Esc never arms the Exit Confirmation");

    // Esc then Ctrl-C is two cancels, not a confirmation.
    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 1, "Ctrl-C cancels again");
    assert!(!scene.exit_armed(), "the second press did not arm the exit");
    assert!(scene.ui.borrow().select(|state| state.turn.hold.is_some()));
}

#[test]
fn ctrl_c_then_esc_then_ctrl_c_on_a_drawn_approval_cancels_again_rather_than_arming_the_exit() {
    let mut scene = Scene::over(approving());

    scene.interrupter().press(CtrlC, true);
    assert_eq!(
        scene.requests().len(),
        1,
        "Ctrl-C cancels and holds the cancel"
    );
    assert!(
        scene.ui.borrow().select(|state| state.turn.hold.is_some()),
        "the Ctrl-C named its cancel"
    );

    // Esc on the same prompt cancels again and leaves the exit closed: it also drops the hold,
    // so the next Ctrl-C is a cancel and not the Exit Confirmation's opening press.
    scene.interrupter().press(Esc, true);
    assert_eq!(scene.requests().len(), 1, "Esc cancels again");
    assert!(!scene.exit_armed(), "Esc never arms the exit");
    assert!(
        scene.ui.borrow().select(|state| state.turn.hold.is_none()),
        "Esc leaves no held cancel behind"
    );

    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 1, "Ctrl-C cancels a third time");
    assert!(!scene.exit_armed(), "the exit was not offered");
}

#[test]
fn a_ctrl_c_after_the_drawn_approvals_cancel_landed_is_the_composers_and_not_a_confirmation() {
    let mut scene = Scene::over(approving());
    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 1);
    // The Agent applied the Cancel: the prompt goes and the turn settles. No drawn prompt holds
    // the keys any more, so a further Ctrl-C is the Composer's and does not confirm a window that
    // was never opened on it.
    scene._live.edit(|root| {
        let mut turns = root.turns_mut_for_test();
        while turns.pop().is_some() {}
    });
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene.agent.borrow_mut().observe_prompts();
    assert!(
        prompt_head(scene.agent.borrow().state()).is_none(),
        "no prompt"
    );

    assert_eq!(
        scene.press(CtrlC, false),
        ArmExit,
        "the Composer arms afresh"
    );
    assert!(!scene.ui.borrow().select(quit), "nothing already confirmed");
}

/// A Session whose waiting approval sits in the second assistant turn: a finalized turn comes
/// first, so the prompt's ordinal is 1 and not the 0 a hold would name if it were stale.
fn approving_after_a_finished_turn() -> Session {
    let mut source = approving();
    let awaiting = source.turns_mut_for_test().remove(0);
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Finalized,
            chrono::Utc::now(),
            vec![],
        )));
    session.turns_mut_for_test().push(awaiting);
    session
}

#[test]
fn a_hold_left_from_another_turn_does_not_reach_the_exit_from_a_drawn_root_approval() {
    // A hold naming the finished first turn is not this prompt's cancel: the next Ctrl-C
    // cancels, rather than offering to quit over work the user never asked to stop.
    let scene = Scene::over(approving_after_a_finished_turn()).holding(0);
    assert_eq!(scene.press(CtrlC, true), CancelTurn(scene.root_id()));
    assert!(!scene.exit_armed());
}

#[test]
fn a_ctrl_c_on_a_drawn_child_approval_never_arms_the_exit() {
    use miso_core::types::Session;
    let mut scene = Scene::over(settled());
    let root = scene.agent.borrow().root().unwrap().clone();
    let (waiting, ids) = test_support::approving(2);
    let metadata = test_support::child_with_outcome(&root, "Reviewer", None)
        .delegation()
        .unwrap()
        .clone();
    let child = Session::delegated_from(waiting, metadata);
    scene._live.edit(|root| root.live_mut().put_child(child));
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().drain_inbound();
    scene.agent.borrow_mut().pin_root();
    scene.agent.borrow_mut().observe_children();
    scene.agent.borrow_mut().observe_prompts();
    scene.requests();

    // Twice, even after a held interruption: a child's prompt denies its calls, never exits.
    for _ in 0..2 {
        scene.interrupter().press(CtrlC, true);
        assert!(!scene.exit_armed());
        assert!(!scene.ui.borrow().select(quit));
    }
    assert!(
        !scene.ui.borrow().select(|state| state.turn.hold.is_some()),
        "denying a child's calls holds nothing"
    );
    let denied: Vec<_> = scene
        .requests()
        .into_iter()
        .map(|(_session, action)| match action {
            Action::ToolApproval {
                tool_item_id,
                decision: miso_core::protocol::Decision::Deny { .. },
            } => tool_item_id,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(denied.len(), ids.len());
}

#[test]
fn a_ctrl_c_on_a_drawn_question_never_arms_the_exit() {
    // A question is never interrupted by the order; its own Esc declines it.
    let scene = Scene::over(asking());
    assert_eq!(scene.press(CtrlC, true), CancelWork);
    assert!(!scene.exit_armed());
}

#[test]
fn an_exit_armed_before_a_drawn_approval_cancels_is_not_confirmed_by_a_ctrl_c_that_cancels() {
    let mut scene = Scene::over(approving()).armed();

    // The Ctrl-C that cancels the drawn prompt is a cancel, not a confirmation of the window
    // that was open on other work.
    scene.interrupter().press(CtrlC, true);
    assert_eq!(scene.requests().len(), 1);
    assert!(!scene.ui.borrow().select(quit), "a cancel does not quit");
    assert!(!scene.exit_armed(), "the stale confirmation is disarmed");
}
