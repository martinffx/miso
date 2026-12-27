use super::*;
use crate::session_store::test_origin;
use miso_core::tool::{ApprovalRequest, ShellApproval};
use miso_core::types::event::SessionDraft;
use miso_core::types::{
    AssistantTurn, GateReview, ReviewReason, ToolItem, ToolItemStatus, Turn, TurnStatus,
};

#[test]
fn auto_approval_and_a_calls_review_state_replay_from_the_log() {
    let approval = ApprovalRequest {
        title: "Run shell command".into(),
        details: serde_json::json!({ "command": "ls" }),
        subject: miso_core::tool::ApprovalSubject::Shell(ShellApproval {
            command: "ls".into(),
            offer: Vec::new(),
            justification: None,
        }),
    };
    let call = ToolItem::fixture_gated(
        "shell",
        r#"{"command":"ls"}"#,
        ToolItemStatus::AwaitingApproval,
        serde_json::json!({ "command": "ls" }),
        approval,
    );
    let id = call.id();
    let base = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        Utc::now(),
        vec![Item::Tool(call)],
    ))]);
    let created = SessionEvent::Created {
        id: base.id(),
        kind: base.kind().clone(),
        origin: test_origin(),
        branch: None,
        created_at: Utc::now(),
        session: Box::new(base.clone()),
    };
    let mut draft = SessionDraft::new(base);
    draft.apply_decider(|s| s.set_auto_approval(true)).unwrap();
    draft.apply_decider(|s| s.begin_review(id)).unwrap();
    let reason = ReviewReason::parse("needs a human").unwrap();
    draft
        .apply_decider(|s| s.escalate_review(id, reason.clone()))
        .unwrap();
    let (live, events, _) = draft.into_parts();

    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("sessions")
        .join("project")
        .join("log.jsonl");
    let (mut log, _) = SessionLog::open_writer(&path, Uuid::nil(), &test_origin()).unwrap();
    let mut all = vec![created];
    all.extend(events);
    log.append(None, all).unwrap();
    log.flush().unwrap();
    drop(log);

    let replayed = SessionLog::open_writer(&path, Uuid::nil(), &test_origin())
        .unwrap()
        .1
        .unwrap();
    assert!(replayed.auto_approval());
    assert_eq!(
        replayed.gated_calls()[0].review(),
        Some(&GateReview::Escalated(reason))
    );
    assert_eq!(
        replayed.durable_value().unwrap(),
        live.durable_value().unwrap()
    );
}
