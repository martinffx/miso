use super::*;
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegatedMessageStatus,
    DelegatedMessageTurn, DelegationMetadata, MessageContent, apply_certain_decider,
};

fn subagent_of(root: &Session) -> Session {
    Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        ),
    )
}

fn say(session: &mut Session, text: &str) -> Uuid {
    let child = subagent_of(session);
    let id = Uuid::new_v4();
    apply_certain_decider(session, |s| {
        s.record_delegated_message(id, &child, MessageContent::Text(text.into()))
    });
    id
}

fn notes(session: &Session) -> Vec<String> {
    prompt_turns_for_pending_call(session)
        .into_iter()
        .filter_map(|turn| match turn {
            PromptTurn::User { content } if content.contains("directly") => Some(content),
            _ => None,
        })
        .collect()
}

fn running_read() -> Item {
    Item::Tool(
        ToolItem::fixture("read", "{}", ToolItemStatus::Running, None)
            .with_origin(ToolItemOrigin::provider("fc_1", "call_1".to_string())),
    )
}

#[test]
fn a_message_is_a_note_that_says_it_went_directly_to_the_subagent() {
    let mut session = Session::with_turns_for_test(vec![assistant_turn(
        TurnStatus::Finalized,
        vec![response_item("done")],
    )]);
    let id = say(&mut session, "use the other file");
    apply_certain_decider(&mut session, |s| {
        s.settle_delegated_message(id, DelegatedMessageStatus::Delivered)
    });

    let prompt = notes(&session);

    assert_eq!(prompt.len(), 1);
    assert!(prompt[0].contains("sent a message directly to Subagent Inspection [general]"));
    assert!(prompt[0].contains("Delivery: delivered"));
    assert!(prompt[0].contains("no action is asked"));
    assert!(prompt[0].ends_with(r#""use the other file""#));
    assert!(!matches!(
        prompt_turns_for_pending_call(&session).last(),
        Some(PromptTurn::Assistant { .. })
    ));
}

#[test]
fn the_prompt_omits_it_while_an_assistant_turn_is_open_and_never_splits_a_tool_call() {
    for open in [
        assistant_turn(TurnStatus::Streaming, vec![response_item("working")]),
        assistant_turn(TurnStatus::AwaitingToolResponse, vec![running_read()]),
    ] {
        let mut session = Session::with_turns_for_test(vec![open]);
        say(&mut session, "stop doing that");

        assert!(notes(&session).is_empty());
    }
}

#[test]
fn it_follows_the_turn_it_waited_for_once_that_turn_ends() {
    let finished = assistant_turn(
        TurnStatus::Finalized,
        vec![running_read_done(), response_item("here is what I found")],
    );
    let mut session = Session::with_turns_for_test(vec![finished]);
    say(&mut session, "also check the tests");

    let prompt = prompt_turns_for_pending_call(&session);

    let call = prompt
        .iter()
        .position(|turn| matches!(turn, PromptTurn::ToolOutput { .. }))
        .expect("the call's output");
    let note = prompt
        .iter()
        .position(
            |turn| matches!(turn, PromptTurn::User { content } if content.contains("directly")),
        )
        .expect("the note");
    assert!(
        prompt[call + 1..note]
            .iter()
            .any(|turn| matches!(turn, PromptTurn::Assistant { .. }))
    );
}

#[test]
fn a_note_before_an_open_turn_stays_so_the_prompt_prefix_does_not_move() {
    let mut session = Session::with_turns_for_test(vec![]);
    say(&mut session, "earlier word");
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::AwaitingToolResponse,
        vec![running_read()],
    ));

    assert_eq!(notes(&session).len(), 1);
}

#[test]
fn a_stop_is_a_note_too_and_a_not_delivered_one_says_why() {
    let mut turn = DelegatedMessageTurn::for_test(
        MessageContent::Stop,
        DelegatedMessageStatus::NotDelivered {
            reason: "it had finished".into(),
        },
    );
    turn = turn.clone();
    let session = Session::with_turns_for_test(vec![Turn::DelegatedMessage(turn)]);

    let prompt = notes(&session);

    assert_eq!(prompt.len(), 1);
    assert!(prompt[0].contains("stopped Subagent Inspection [general]"));
    assert!(prompt[0].contains("not delivered (it had finished)"));
}

fn running_read_done() -> Item {
    Item::Tool(
        ToolItem::fixture(
            "read",
            "{}",
            ToolItemStatus::Completed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "file text".into(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_2", "call_2".to_string())),
    )
}
