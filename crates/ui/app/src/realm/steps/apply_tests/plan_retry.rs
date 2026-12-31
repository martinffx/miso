use super::*;
use miso_core::types::{
    ApprovalNote, BuildContext, InterruptCause, PlanDecision, apply_certain_decider,
};
use miso_ui_store::agent::ItemState;
use miso_ui_store::test_support::ask_plan_review;

fn approve(context: BuildContext) -> PlanDecision {
    PlanDecision::Approve {
        context,
        note: None,
    }
}

/// Why the last decision for the review now published failed, as that review shows it.
fn reason(rig: &Rig) -> Option<String> {
    let request = rig.agent.borrow().root()?.plan_review()?.tool_item_id;
    rig.ui
        .borrow()
        .select(|ui| ui.turn.review_failure(request).map(str::to_owned))
}

fn failed_handoff() -> Rig {
    let mut rig = Rig::new();
    rig.publish(|s| {
        ask_plan_review(s, "/tmp/plan.md", "# Draft");
    });
    let key = rig.agent.borrow().shown_plan_review().unwrap().0;
    rig.agent
        .borrow_mut()
        .decide_plan(key, approve(BuildContext::Clear));
    rig.sent.try_recv().unwrap();
    rig.answer(Reply::Failed {
        message: "startup failed".into(),
    });
    rig.observe();
    assert_eq!(reason(&rig).as_deref(), Some("startup failed"));
    rig
}

#[test]
fn plan_retry_clears_a_review_notice_and_no_other() {
    for decision in [
        approve(BuildContext::Keep),
        PlanDecision::Revise(ApprovalNote::parse("revise").unwrap()),
    ] {
        let mut rig = failed_handoff();
        let key = rig.agent.borrow().shown_plan_review().unwrap().0;
        rig.agent.borrow_mut().decide_plan(key, decision);
        rig.sent.try_recv().unwrap();
        rig.answer(accepted_without_outcome());
        rig.observe();
        assert_eq!(reason(&rig), None);
    }

    let mut rig = failed_handoff();
    rig.dispatch(UiAction::Turn(TurnAction::Notice(Some(
        TurnSummary::Error("other".into()),
    ))));
    let key = rig.agent.borrow().shown_plan_review().unwrap().0;
    rig.agent
        .borrow_mut()
        .decide_plan(key, approve(BuildContext::Keep));
    rig.sent.try_recv().unwrap();
    rig.answer(accepted_without_outcome());
    rig.observe();
    assert_eq!(rig.notice().as_deref(), Some("other"));
}

#[test]
fn accepting_a_replacement_review_clears_the_notice_of_the_one_it_replaced() {
    let mut rig = failed_handoff();
    rig.publish(|s| {
        let mut review = s.plan_review().unwrap().clone();
        review.review_id = Uuid::new_v4();
        apply_decider(s, |s| s.request_plan_review(review)).unwrap();
    });
    assert_eq!(reason(&rig).as_deref(), Some("startup failed"));

    let key = rig.agent.borrow().shown_plan_review().unwrap().0;
    rig.agent
        .borrow_mut()
        .decide_plan(key, approve(BuildContext::Keep));
    rig.sent.try_recv().unwrap();
    rig.answer(accepted_without_outcome());
    rig.observe();
    assert_eq!(reason(&rig), None);
}

#[test]
fn a_failure_for_a_replaced_request_leaves_the_new_review_open_and_clean() {
    let mut rig = Rig::new();
    rig.publish(|s| {
        ask_plan_review(s, "/tmp/plan.md", "# A");
    });
    let key = rig.agent.borrow().shown_plan_review().unwrap().0;
    rig.agent
        .borrow_mut()
        .decide_plan(key, approve(BuildContext::Clear));
    rig.sent.try_recv().unwrap();
    // Another terminal settles A, and the model asks for B.
    rig.publish(|s| {
        apply_certain_decider(s, |s| s.interrupt_assistant_turn(InterruptCause::UserStop));
        ask_plan_review(s, "/tmp/plan.md", "# B");
    });

    rig.answer(Reply::Failed {
        message: "startup failed".into(),
    });
    rig.observe();

    assert_eq!(reason(&rig), None);
    let (_, state) = rig.agent.borrow().shown_plan_review().unwrap();
    assert_eq!(state, ItemState::Open);
}
