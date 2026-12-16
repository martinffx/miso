//! The review of a Subagent's call once a message sent to it has replaced its assignment as the
//! request.

use super::*;
use crate::agent::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item,
    ResponseItem, ToolItem, ToolItemStatus, Turn, TurnStatus, UserMessage, apply_certain_decider,
    apply_decider,
};
use crate::tool::{ApprovalRequest, ShellApproval};
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

const ASSIGNMENT: &str = "Inspect src/agent and run cargo test";

/// A Subagent that answered its assignment, was sent `message`, and now waits on a gated shell call.
fn messaged_subagent(message: Option<&str>) -> (Session, crate::agent::types::ItemId) {
    let mut session = Session::default();
    if let Some(message) = message {
        let turn = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new(message))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(turn)).unwrap();
        let ids = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
        apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&ids)).unwrap();
    }
    let command = "cargo test --locked";
    let approval = ApprovalRequest {
        title: "Run shell command".into(),
        details: json!({ "command": command, "shell": "/bin/zsh", "workspace_root": "/repo" }),
        shell: Some(ShellApproval {
            command: command.into(),
            offer: Vec::new(),
        }),
    };
    let gated = ToolItem::fixture_gated(
        "shell",
        json!({ "command": command }).to_string(),
        ToolItemStatus::AwaitingApproval,
        json!({ "command": command }),
        approval,
    );
    let gated_id = gated.id();
    let mut session = Session::delegated_from(
        session,
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: ASSIGNMENT.into(),
            },
            "Run tests".into(),
        ),
    );
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::AwaitingToolResponse,
            Utc::now(),
            vec![
                Item::Response(ResponseItem::for_test("Running it now.")),
                Item::Tool(gated),
            ],
        )));
    (session, gated_id)
}

#[test]
fn a_review_after_a_follow_up_message_sees_the_message_and_the_original_assignment_once() {
    let (session, gated) = messaged_subagent(Some("Now only the unit tests"));

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert_eq!(
        request.user_request,
        format!("Now only the unit tests\n\nOriginal assignment:\n{ASSIGNMENT}")
    );
    assert_eq!(request.user_request.matches(ASSIGNMENT).count(), 1);
    assert!(!request.recent_conversation.contains(ASSIGNMENT));
}

#[test]
fn a_review_before_any_message_still_sees_the_assignment_alone() {
    let (session, gated) = messaged_subagent(None);

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert_eq!(request.user_request, ASSIGNMENT);
}

#[test]
fn a_long_message_and_a_long_assignment_are_each_bounded() {
    let (mut session, gated) = messaged_subagent(Some(&"m".repeat(MAX_TEXT_CHARS * 2)));
    let long = "a".repeat(MAX_TEXT_CHARS * 2);
    let mut metadata = session.delegation().unwrap().clone();
    metadata.assignment.text = long;
    session = Session::delegated_from(session, metadata);

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert!(request.user_request.chars().count() <= 2 * MAX_TEXT_CHARS + 30);
    assert!(request.user_request.contains("Original assignment:"));
}
