use super::*;
use crate::types::{
    PipedText, ToolItemOrigin, TurnId, UserMessage, apply_certain_decider, apply_decider,
};

const DIFF: &str = "@@ -1 +1 @@\n-/clear\n+ kept\n";

fn piped_message(content: &str, piped: &str) -> UserMessage {
    UserMessage {
        content: content.into(),
        skill_request: None,
        piped: Some(PipedText::parse(piped).unwrap()),
        plan: None,
    }
}

fn read_snapshot(path: &str, output: &str) -> ToolItem {
    ToolItem::fixture(
        "read",
        serde_json::to_string(&crate::tool::ReadArguments::new(path)).unwrap(),
        ToolItemStatus::Completed,
        Some(crate::types::fixture_tool_result(
            ToolItemStatus::Completed,
            output.to_string(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("call_user_read"))
}

/// A Session whose Submitting User Turn holds two items with Piped Text and one file snapshot.
fn submitting_session() -> (Session, TurnId) {
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("review this", DIFF))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn, piped_message("and the tests", "SECOND\n"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(turn, vec![read_snapshot("notes.txt", "1:durable")])
    })
    .unwrap();
    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![turn]
    );
    (session, turn)
}

fn projection_of(session: &Session) -> PromptProjection {
    prompt_projection_with_limits(
        &PromptMode::new("code", "Code", "instructions").unwrap(),
        &InstructionSet::default(),
        session,
        Vec::new(),
        &ToolLimits::default(),
    )
}

#[test]
fn a_user_turn_projects_its_text_then_each_piped_text_then_its_tool_calls() {
    let (session, _) = submitting_session();
    let projection = projection_of(&session);

    let turns = projection.turns();
    assert_eq!(turns.len(), 5);
    assert_eq!(
        turns[0],
        PromptTurn::User {
            content: "review this\n\nand the tests".to_string(),
        }
    );
    let PromptTurn::User { content } = &turns[1] else {
        panic!(
            "expected the piped text as its own user message, got {:?}",
            turns[1]
        );
    };
    assert_eq!(
        content.strip_prefix("Piped input (data):\n"),
        Some(DIFF),
        "the piped text is labelled and its contents are unchanged"
    );
    assert_eq!(
        turns[2],
        PromptTurn::User {
            content: "Piped input (data):\nSECOND\n".to_string(),
        }
    );
    assert!(matches!(turns[3], PromptTurn::ToolCall { .. }));
    assert!(matches!(turns[4], PromptTurn::ToolOutput { .. }));
    let PromptTurn::ToolOutput { output, .. } = &turns[4] else {
        unreachable!()
    };
    assert_eq!(output, "1:durable");
}

#[test]
fn every_message_of_a_submitting_turn_is_submitted_by_the_call() {
    let (session, _) = submitting_session();
    let projection = projection_of(&session);

    for (index, turn) in projection.turns().iter().enumerate() {
        assert!(
            projection.submits(index),
            "{turn:?} of the Submitting turn must be submitted"
        );
    }
    assert_eq!(
        projection
            .turns()
            .iter()
            .filter(|turn| matches!(turn, PromptTurn::User { .. }))
            .count(),
        3,
        "the turn's text and its two piped texts"
    );
}

#[test]
fn a_done_turn_keeps_its_piped_text_without_being_submitted() {
    let mut session = Session::default();
    let earlier = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("earlier", "EARLIER\n"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(earlier)).unwrap();
    let done = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&done)).unwrap();
    let now = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("now", "NOW\n"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(now)).unwrap();
    let _ = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let projection = projection_of(&session);

    assert_eq!(
        projection.turns(),
        [
            PromptTurn::User {
                content: "earlier".to_string(),
            },
            PromptTurn::User {
                content: "Piped input (data):\nEARLIER\n".to_string(),
            },
            PromptTurn::User {
                content: "now".to_string(),
            },
            PromptTurn::User {
                content: "Piped input (data):\nNOW\n".to_string(),
            },
        ]
    );
    assert!(
        !projection.submits(0) && !projection.submits(1),
        "the done turn's text and piped text are not submitted"
    );
    assert!(
        projection.submits(2) && projection.submits(3),
        "the submitting turn's text and piped text are both submitted"
    );
}
