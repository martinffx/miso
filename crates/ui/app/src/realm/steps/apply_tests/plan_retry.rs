use super::*;
use miso_core::types::{
    ApprovalNote, BuildContext, PlanDecision, PlanReview, apply_certain_decider,
    apply_start_assistant_turn,
};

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
        apply_start_assistant_turn(s).unwrap();
        let id = apply_decider(s, |s| {
            s.append_provider_tool_call("fp", "call_p", "plan", r#"{"action":"request_approval"}"#)
        })
        .unwrap();
        apply_decider(s, |s| {
            s.request_plan_review(PlanReview {
                tool_item_id: id,
                review_id: Uuid::new_v4(),
                path: "/tmp/plan.md".into(),
                markdown: "# Draft".into(),
            })
        })
        .unwrap();
        assert!(apply_certain_decider(s, |s| s.await_tool_response()));
    });
    let request = rig
        .agent
        .borrow()
        .root()
        .unwrap()
        .plan_review()
        .unwrap()
        .tool_item_id;
    rig.dispatch(UiAction::Turn(TurnAction::ReviewSent(request)));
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
