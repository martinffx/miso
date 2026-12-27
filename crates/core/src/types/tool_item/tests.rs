use super::*;
use crate::tool::{ApprovalRequest, ToolOutput, ToolResult};
use serde_json::json;

fn gate() -> ToolGate {
    ToolGate::new(
        json!({"command": "ls"}),
        ApprovalRequest {
            subject: crate::tool::ApprovalSubject::Other,
            title: "Run".into(),
            details: json!({}),
        },
    )
}

fn note(text: &str) -> ApprovalNote {
    ApprovalNote::parse(text).unwrap()
}

fn approval(by: Approver) -> Approval {
    Approval::new(gate(), by)
}

fn completed() -> ToolResult {
    ToolResult::Completed {
        output: ToolOutput::from("done"),
    }
}

fn denied() -> ToolResult {
    ToolResult::Denied {
        message: "no".into(),
    }
}

fn awaiting(review: GateReview) -> ToolItemLifecycle {
    ToolItemLifecycle::AwaitingApproval {
        gate: gate(),
        review,
    }
}

fn reason(text: &str) -> ReviewReason {
    ReviewReason::parse(text).unwrap()
}

#[test]
fn every_lifecycle_variant_round_trips_through_serde() {
    let manual = || Approver::Manual {
        note: Some(note("ok")),
    };
    let settled = |result, clearance| Settlement { result, clearance };
    let lifecycles = [
        ToolItemLifecycle::Pending(ToolPreparation::Unprepared),
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({"a": 1}))),
        awaiting(GateReview::Manual),
        awaiting(GateReview::Reviewing),
        awaiting(GateReview::Escalated(reason("needs user"))),
        ToolItemLifecycle::Approved(approval(Approver::Auto)),
        ToolItemLifecycle::Approved(approval(Approver::Model)),
        ToolItemLifecycle::Approved(approval(manual())),
        ToolItemLifecycle::Running(Admitted::Ungated(json!({}))),
        ToolItemLifecycle::Running(Admitted::Approved(approval(manual()))),
        ToolItemLifecycle::Settled(settled(
            completed(),
            Clearance::Ungated(ToolPreparation::Prepared(json!({}))),
        )),
        ToolItemLifecycle::Settled(settled(
            completed(),
            Clearance::Approved(approval(manual())),
        )),
        ToolItemLifecycle::Settled(settled(denied(), Clearance::Denied(gate()))),
        ToolItemLifecycle::Settled(settled(
            ToolResult::Cancelled { output: None },
            Clearance::Unanswered(gate()),
        )),
        ToolItemLifecycle::Settled(settled(
            ToolResult::Cancelled { output: None },
            Clearance::Ungated(ToolPreparation::Unprepared),
        )),
    ];
    for lifecycle in lifecycles {
        let encoded = serde_json::to_value(&lifecycle).unwrap();
        assert_eq!(
            serde_json::from_value::<ToolItemLifecycle>(encoded.clone()).unwrap(),
            lifecycle,
            "{encoded}"
        );
    }
}

#[test]
fn a_denial_is_legal_only_from_awaiting_approval_and_keeps_the_gate() {
    let waiting = awaiting(GateReview::Manual);
    let settled = waiting.settled(denied()).unwrap();
    assert_eq!(settled.status(), ToolItemStatus::Denied);
    assert_eq!(settled.approval(), Some(&*gate().approval));
    assert_eq!(
        settled.canonical_arguments(),
        Some(&json!({"command": "ls"}))
    );

    let approved = waiting.approved(Approver::Auto).unwrap();
    assert!(approved.settled(denied()).is_err());
    assert!(approved.started().unwrap().settled(denied()).is_err());
    assert!(
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({})))
            .settled(denied())
            .is_err()
    );
}

#[test]
fn a_cancelled_call_that_was_still_waiting_keeps_its_gate() {
    let cancelled = awaiting(GateReview::Manual)
        .settled(ToolResult::Cancelled { output: None })
        .unwrap();
    assert_eq!(cancelled.approval(), Some(&*gate().approval));
}

#[test]
fn the_approval_note_survives_approved_running_and_settled_into_the_model_output() {
    let waiting = awaiting(GateReview::Manual);
    let approved = waiting
        .approved(Approver::Manual {
            note: Some(note("go ahead")),
        })
        .unwrap();
    let running = approved.started().unwrap();
    let settled = running.settled(completed()).unwrap();
    for lifecycle in [&approved, &running, &settled] {
        assert_eq!(lifecycle.approval_note(), Some(&note("go ahead")));
    }
    let mut item = ToolItem::fixture("shell", "{}", ToolItemStatus::Pending, None);
    item.lifecycle = settled.into();
    assert_eq!(item.model_output().unwrap(), "done\n\nUser note: go ahead");
}

#[test]
fn calls_without_a_user_note_have_an_unchanged_model_output() {
    for by in [
        Approver::Auto,
        Approver::Model,
        Approver::Manual { note: None },
    ] {
        let settled = awaiting(GateReview::Manual)
            .approved(by)
            .unwrap()
            .started()
            .unwrap()
            .settled(completed())
            .unwrap();
        let mut item = ToolItem::fixture("shell", "{}", ToolItemStatus::Pending, None);
        item.lifecycle = settled.into();
        assert_eq!(item.model_output().unwrap(), "done");
    }
}

#[test]
fn origins_serialize_internally_tagged_and_round_trip() {
    for (origin, expected) in [
        (
            ToolItemOrigin::provider("fc_1", "call_1"),
            json!({"kind": "provider", "provider_item_id": "fc_1", "call_id": "call_1"}),
        ),
        (
            ToolItemOrigin::user_context("call_2"),
            json!({"kind": "user_context", "call_id": "call_2"}),
        ),
    ] {
        let encoded = serde_json::to_value(&origin).unwrap();
        assert_eq!(encoded, expected);
        assert_eq!(
            serde_json::from_value::<ToolItemOrigin>(encoded).unwrap(),
            origin
        );
    }
}

#[test]
fn a_provider_origin_without_a_call_id_is_rejected() {
    serde_json::from_value::<ToolItemOrigin>(
        json!({"kind": "provider", "provider_item_id": "fc_1"}),
    )
    .unwrap_err();
}

#[test]
fn review_reason_parse_trims_and_enforces_non_empty_and_500_char_limit() {
    assert!(ReviewReason::parse("").is_err());
    assert!(ReviewReason::parse(" \n\t ").is_err());
    assert_eq!(
        ReviewReason::parse("  check this \n").unwrap().as_str(),
        "check this"
    );

    let at_limit = "é".repeat(500);
    assert_eq!(ReviewReason::parse(&at_limit).unwrap().as_str(), at_limit);
    let over_limit = "é".repeat(501);
    assert!(ReviewReason::parse(&over_limit).is_err());

    let encoded = serde_json::to_value(ReviewReason::parse("escalate").unwrap()).unwrap();
    assert_eq!(encoded, json!("escalate"));
    assert_eq!(
        serde_json::from_value::<ReviewReason>(json!("  trimmed  "))
            .unwrap()
            .as_str(),
        "trimmed"
    );
    assert!(serde_json::from_value::<ReviewReason>(json!("   ")).is_err());
    assert!(serde_json::from_value::<ReviewReason>(json!(over_limit)).is_err());
}

#[test]
fn review_reason_from_model_text_collapses_whitespace_runs_before_truncating() {
    assert_eq!(
        ReviewReason::from_model_text("needs\n\n  confirmation\t now").as_str(),
        "needs confirmation now"
    );
    let padded = "ab \n ".repeat(400);
    let reason = ReviewReason::from_model_text(&padded);
    assert!(!reason.as_str().contains("  "));
    assert!(!reason.as_str().contains('\n'));
    assert_eq!(
        reason.as_str().chars().count(),
        super::review::MAX_REVIEW_REASON_CHARS
    );
}

#[test]
fn review_reason_from_model_text_trims_defaults_empty_and_truncates_to_500_chars() {
    assert_eq!(
        ReviewReason::from_model_text("").as_str(),
        "no reason given"
    );
    assert_eq!(
        ReviewReason::from_model_text(" \n\t ").as_str(),
        "no reason given"
    );
    assert_eq!(
        ReviewReason::from_model_text("  needs confirmation  ").as_str(),
        "needs confirmation"
    );

    let over = "é".repeat(505);
    let truncated = ReviewReason::from_model_text(&over);
    assert_eq!(truncated.as_str().chars().count(), 500);
    assert_eq!(truncated.as_str(), "é".repeat(500));

    let spaced = format!("{}   tail", "a".repeat(498));
    let trimmed_truncated = ReviewReason::from_model_text(&spaced);
    // The whitespace run collapses to one space first, so one more character fits.
    assert_eq!(trimmed_truncated.as_str(), format!("{} t", "a".repeat(498)));
}

#[test]
fn awaiting_approval_serde_preserves_legacy_shape_and_defaults_missing_review_to_manual() {
    let manual = awaiting(GateReview::Manual);
    let encoded = serde_json::to_value(&manual).unwrap();
    assert_eq!(
        encoded,
        json!({"AwaitingApproval": serde_json::to_value(gate()).unwrap()})
    );
    assert!(encoded["AwaitingApproval"].get("review").is_none());

    let legacy = json!({"AwaitingApproval": serde_json::to_value(gate()).unwrap()});
    assert_eq!(
        serde_json::from_value::<ToolItemLifecycle>(legacy).unwrap(),
        manual
    );

    let reviewing = awaiting(GateReview::Reviewing);
    let encoded_reviewing = serde_json::to_value(&reviewing).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolItemLifecycle>(encoded_reviewing).unwrap(),
        reviewing
    );

    let escalated = awaiting(GateReview::Escalated(reason("uncertain")));
    let encoded_escalated = serde_json::to_value(&escalated).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolItemLifecycle>(encoded_escalated).unwrap(),
        escalated
    );

    let mut bad_empty = serde_json::to_value(gate()).unwrap();
    bad_empty["review"] = json!({"Escalated": "   "});
    assert!(
        serde_json::from_value::<ToolItemLifecycle>(json!({"AwaitingApproval": bad_empty}))
            .is_err()
    );

    let mut bad_long = serde_json::to_value(gate()).unwrap();
    bad_long["review"] = json!({"Escalated": "x".repeat(501)});
    assert!(
        serde_json::from_value::<ToolItemLifecycle>(json!({"AwaitingApproval": bad_long})).is_err()
    );
}

#[test]
fn review_transitions_follow_manual_to_reviewing_to_escalated() {
    let manual = awaiting(GateReview::Manual);
    assert_eq!(manual.review(), Some(&GateReview::Manual));
    assert!(!manual.is_reviewing());

    let reviewing = manual.begin_review().unwrap();
    assert_eq!(reviewing.review(), Some(&GateReview::Reviewing));
    assert!(reviewing.is_reviewing());

    let escalated = reviewing.escalate_review(reason("ask user")).unwrap();
    assert_eq!(
        escalated.review(),
        Some(&GateReview::Escalated(reason("ask user")))
    );
    assert!(!escalated.is_reviewing());

    assert!(reviewing.begin_review().is_err());
    assert!(escalated.begin_review().is_err());
    assert!(manual.escalate_review(reason("x")).is_err());
    assert!(escalated.escalate_review(reason("x")).is_err());

    let non_waiting = [
        ToolItemLifecycle::pending(),
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({}))),
        manual.approved(Approver::Auto).unwrap(),
        manual.approved(Approver::Auto).unwrap().started().unwrap(),
        manual.settled(denied()).unwrap(),
    ];
    for lifecycle in non_waiting {
        assert_eq!(lifecycle.review(), None);
        assert!(lifecycle.begin_review().is_err());
        assert!(lifecycle.escalate_review(reason("x")).is_err());
    }
}

#[test]
fn approving_or_denying_a_reviewed_call_drops_the_review_from_records() {
    for waiting in [
        awaiting(GateReview::Reviewing),
        awaiting(GateReview::Escalated(reason("needs review"))),
    ] {
        let approved = waiting.approved(Approver::Model).unwrap();
        assert_eq!(approved.review(), None);
        let approved_json = serde_json::to_string(&approved).unwrap();
        assert!(!approved_json.contains("review"), "{approved_json}");
        assert!(!approved_json.contains("needs review"), "{approved_json}");

        let settled_ok = approved.started().unwrap().settled(completed()).unwrap();
        assert_eq!(settled_ok.review(), None);
        let settled_ok_json = serde_json::to_string(&settled_ok).unwrap();
        assert!(!settled_ok_json.contains("review"), "{settled_ok_json}");

        let settled_denied = waiting.settled(denied()).unwrap();
        assert_eq!(settled_denied.review(), None);
        let settled_denied_json = serde_json::to_string(&settled_denied).unwrap();
        assert!(
            !settled_denied_json.contains("review"),
            "{settled_denied_json}"
        );
    }
}

#[test]
fn tool_gate_approval_and_clearance_serialization_unchanged() {
    let gate_json = serde_json::to_value(gate()).unwrap();
    assert_eq!(
        gate_json,
        json!({
            "arguments": {"command": "ls"},
            "approval": {
                "title": "Run",
                "details": {}
            }
        })
    );

    let approval_val = approval(Approver::Model);
    let approval_json = serde_json::to_value(&approval_val).unwrap();
    assert_eq!(
        serde_json::from_value::<Approval>(approval_json).unwrap(),
        approval_val
    );

    for clearance in [
        Clearance::Ungated(ToolPreparation::Prepared(json!({"x": 1}))),
        Clearance::Approved(approval(Approver::Model)),
        Clearance::Denied(gate()),
        Clearance::Unanswered(gate()),
    ] {
        let encoded = serde_json::to_value(&clearance).unwrap();
        assert_eq!(
            serde_json::from_value::<Clearance>(encoded).unwrap(),
            clearance
        );
    }
}

#[test]
fn a_new_input_replaces_the_parsed_question() {
    let input = |question: &str| {
        json!({"questions": [{
            "id": "q",
            "question": question,
            "options": [{"label": "Yes"}],
        }]})
        .to_string()
    };
    let mut item = ToolItem::fixture("question", input("Old?"), ToolItemStatus::Pending, None);
    let old = item.question_request().expect("a valid question");

    item.set_input_for_test(input("New?"));

    let new = item.question_request().expect("a valid question");
    assert_ne!(new, old);
}
