use super::*;
use crate::tool::{ApprovalRequest, ToolOutput, ToolResult};
use serde_json::json;

fn gate() -> ToolGate {
    ToolGate::new(
        json!({"command": "ls"}),
        ApprovalRequest {
            shell: None,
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

#[test]
fn every_lifecycle_variant_round_trips_through_serde() {
    let manual = || Approver::Manual {
        note: Some(note("ok")),
    };
    let settled = |result, clearance| Settlement { result, clearance };
    let lifecycles = [
        ToolItemLifecycle::Pending(ToolPreparation::Unprepared),
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(json!({"a": 1}))),
        ToolItemLifecycle::AwaitingApproval(gate()),
        ToolItemLifecycle::Approved(approval(Approver::Auto)),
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
    let waiting = ToolItemLifecycle::AwaitingApproval(gate());
    let settled = waiting.settled(denied()).unwrap();
    assert_eq!(settled.status(), ToolItemStatus::Denied);
    assert_eq!(settled.approval(), Some(&gate().approval));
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
    let cancelled = ToolItemLifecycle::AwaitingApproval(gate())
        .settled(ToolResult::Cancelled { output: None })
        .unwrap();
    assert_eq!(cancelled.approval(), Some(&gate().approval));
}

#[test]
fn the_approval_note_survives_approved_running_and_settled_into_the_model_output() {
    let waiting = ToolItemLifecycle::AwaitingApproval(gate());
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
    for by in [Approver::Auto, Approver::Manual { note: None }] {
        let settled = ToolItemLifecycle::AwaitingApproval(gate())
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
