use super::*;

#[test]
fn text_and_highlight_survive_highlight_moves_and_a_refresh() {
    let mut rig = Rig::typed_then_on("keep me", 0);
    rig.press(Key::Down);
    rig.replace(PATH, &plan(3));
    let screen = rig.draw();
    assert!(shows(&screen, "keep me"), "{screen:#?}");
    assert!(highlighted(&screen).starts_with("❯ 2."), "{screen:#?}");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Clear, "keep me")));
}

#[test]
fn a_failed_decision_shows_its_reason_keeps_the_text_and_can_be_retried() {
    let mut rig = Rig::typed_then_on("keep me", 1);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Clear, "keep me")));
    assert!(shows(&rig.draw(), "Sent; waiting for the agent."));
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None, "a decision in flight is not sent twice");

    rig.fail("startup failed");

    let screen = rig.draw();
    assert!(shows(&screen, "startup failed"), "{screen:#?}");
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None, "the retry waits again");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Clear, "keep me")));
}

#[test]
fn a_rejected_decision_shows_its_reason_keeps_the_text_and_can_be_sent_again() {
    let mut rig = Rig::typed_then_on("keep me", 0);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "keep me")));

    rig.refuse(Reply::Rejected {
        reason: Rejection::NotWaiting,
    });

    let screen = rig.draw();
    assert!(
        shows(&screen, &Rejection::NotWaiting.to_string()),
        "{screen:#?}"
    );
    assert!(shows(&screen, "keep me"), "{screen:#?}");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "keep me")));
}

#[test]
fn a_new_request_for_the_same_plan_starts_over() {
    let mut rig = Rig::typed_then_on("old text", 0);
    rig.press_with(Key::Down, KeyModifiers::CONTROL);
    rig.request_again(PATH, &plan(80));
    let screen = rig.draw();
    assert!(!shows(&screen, "old text"), "{screen:#?}");
    assert_eq!(screen[0], "   # Plan", "{screen:#?}");
    assert!(highlighted(&screen).starts_with("❯ 1."), "{screen:#?}");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "")));
}

#[test]
fn the_reason_stays_on_a_replacement_review_until_a_decision_is_accepted() {
    let mut rig = Rig::ready();
    rig.press(Key::Enter);
    rig.sent();
    rig.fail("the plan changed");
    rig.replace(PATH, "# Changed");
    let screen = rig.draw();
    assert!(shows(&screen, "the plan changed"), "{screen:#?}");
    rig.wait();
    rig.press(Key::Enter);
    rig.sent();
    rig.accept();
    assert!(!shows(&rig.draw(), "the plan changed"));
}

#[test]
fn the_reason_does_not_follow_to_another_request() {
    let mut rig = Rig::ready();
    rig.press(Key::Enter);
    rig.sent();
    rig.fail("startup failed");
    rig.request_again(PATH, &plan(3));
    let screen = rig.draw();
    assert!(!shows(&screen, "startup failed"), "{screen:#?}");
    let notice = rig.ui.borrow().select(|ui| ui.turn.notice());
    assert_eq!(notice, None, "nor outside the review");
}

#[test]
fn another_notice_is_not_the_review_reason() {
    let mut rig = Rig::new();
    rig.ui
        .borrow_mut()
        .dispatch(UiAction::Turn(TurnAction::Notice(Some(
            miso_ui_store::turn::TurnSummary::Error("unrelated".into()),
        ))));
    assert!(!shows(&rig.draw(), "unrelated"));
}

#[test]
fn an_accepted_revise_leaves_no_text_for_the_next_review() {
    let mut rig = Rig::typed_then_on("split step 2", 2);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("split step 2")));
    rig.accept();
    rig.request_again(PATH, &plan(3));
    let screen = rig.draw();
    assert!(!shows(&screen, "split step 2"), "{screen:#?}");
    assert!(highlighted(&screen).starts_with("❯ 1."), "{screen:#?}");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "")));
}

/// A Refresh replaces the review of the same request, so the text stays.
#[test]
fn an_accepted_refresh_keeps_the_text() {
    let mut rig = Rig::typed_then_on("keep me", 0);
    let key = rig.agent.borrow().shown_plan_review().unwrap().0;
    rig.agent
        .borrow_mut()
        .decide_plan(key, PlanDecision::Refresh);
    rig.sent();
    rig.accept();
    rig.replace(PATH, &plan(3));
    assert!(shows(&rig.draw(), "keep me"));
}

#[test]
fn a_review_of_another_path_starts_over() {
    let mut rig = Rig::typed_then_on("old text", 2);
    rig.press_with(Key::Down, KeyModifiers::CONTROL);
    rig.replace("/tmp/plans/other.md", &plan(80));
    let screen = rig.draw();
    assert!(!shows(&screen, "old text"), "{screen:#?}");
    assert_eq!(screen[0], "   # Plan", "{screen:#?}");
    assert!(highlighted(&screen).starts_with("❯ 1."), "{screen:#?}");
}

#[test]
fn a_refresh_keeps_the_scroll_within_the_new_plan() {
    let mut rig = Rig::ready();
    rig.press(Key::End);
    rig.replace(PATH, &plan(40));
    assert!(shows(&rig.draw(), "The end"));
    rig.replace(PATH, "# Short");
    assert!(shows(&rig.draw(), "Short"));
}

#[test]
fn esc_closes_the_review_once_the_agent_is_gone() {
    let mut rig = Rig::ready();
    rig.press(Key::Enter);
    rig.sent();
    rig.press(Key::Esc);
    assert!(rig.agent.borrow().shown_plan_review().is_some());
    miso_ui_store::test_support::disconnect(&rig.live.wire, &mut rig.agent.borrow_mut());
    rig.press(Key::Esc);
    assert!(rig.agent.borrow().shown_plan_review().is_none());
    assert_eq!(rig.sent(), None);
}

/// The Activity Row is not drawn under the review, so it says itself that the Agent is gone.
#[test]
fn a_lost_agent_shows_in_the_review_at_once_in_place_of_the_wait() {
    for sent in [false, true] {
        let mut rig = Rig::ready();
        if sent {
            rig.press(Key::Enter);
            rig.sent();
        }
        miso_ui_store::test_support::disconnect(&rig.live.wire, &mut rig.agent.borrow_mut());
        // As the frame that sees the loss does.
        rig.agent.borrow_mut().mark_closed();
        // The shortest frame with room for a message has the error.
        for height in [20, 6] {
            let screen = rig.screen(80, height);
            assert!(
                shows(&screen, "agent command channel closed"),
                "{sent}: {screen:#?}"
            );
            assert!(!shows(&screen, "Sent; waiting"), "{screen:#?}");
        }
    }
}
