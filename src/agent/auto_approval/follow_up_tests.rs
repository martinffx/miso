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

/// A Subagent that answered its assignment, was sent `messages` in one User Turn, and now waits on a gated shell call.
fn messaged_subagent(messages: &[&str]) -> (Session, crate::agent::types::ItemId) {
    let mut session = Session::default();
    if let Some((first, more)) = messages.split_first() {
        let turn = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new(*first))
        })
        .unwrap();
        for message in more {
            apply_decider(&mut session, |s| {
                s.append_to_user_turn(turn, UserMessage::new(*message))
            })
            .unwrap();
        }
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
    let (session, gated) = messaged_subagent(&["Now only the unit tests"]);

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
    let (session, gated) = messaged_subagent(&[]);

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert_eq!(request.user_request, ASSIGNMENT);
}

#[test]
fn a_long_message_and_a_long_assignment_are_each_bounded() {
    let (mut session, gated) = messaged_subagent(&[&"m".repeat(MAX_TEXT_CHARS * 2)]);
    let long = "a".repeat(MAX_TEXT_CHARS * 2);
    let mut metadata = session.delegation().unwrap().clone();
    metadata.assignment.text = long;
    session = Session::delegated_from(session, metadata);

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert!(request.user_request.chars().count() <= 2 * MAX_TEXT_CHARS + 30);
    assert!(request.user_request.contains("Original assignment:"));
}

#[test]
fn a_long_message_does_not_hide_a_later_one_in_the_same_turn() {
    let long = "m".repeat(MAX_TEXT_CHARS * 2);
    let (session, gated) = messaged_subagent(&[&long, "Do not run make migrate"]);

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert!(request.user_request.contains("Do not run make migrate"));
    assert!(!request.user_request.contains(&long), "the long one is cut");
}

#[test]
fn a_queued_message_behind_long_ones_is_in_the_recent_conversation() {
    let (mut session, gated) = messaged_subagent(&[]);
    let long = "m".repeat(MAX_TEXT_CHARS * 2);
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(long.clone()))
    })
    .unwrap();
    for message in [long.as_str(), "Do not run make migrate"] {
        apply_decider(&mut session, |s| {
            s.append_to_user_turn(turn, UserMessage::new(message))
        })
        .unwrap();
    }

    let request = ReviewRequest::from_session(&session, gated).unwrap();

    assert!(
        request
            .recent_conversation
            .ends_with("User [steering]: Do not run make migrate")
    );
}
