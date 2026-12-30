use super::*;
use crate::protocol::Action;
use crate::types::apply_decider;

const DIFF: &str = "@@ -1 +1 @@\n-/clear\n+ kept\n";

fn piped(text: &str) -> PipedText {
    PipedText::parse(text).unwrap()
}

fn piped_message(content: &str, piped_text: &str) -> UserMessage {
    UserMessage {
        content: content.into(),
        skill_request: None,
        piped: Some(piped(piped_text)),
        plan: None,
    }
}

#[test]
fn a_user_item_round_trips_with_piped_text_and_one_without_it_is_unchanged() {
    let legacy = serde_json::json!({"text": "hello"});
    let item: UserItem = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(item.piped(), None);
    assert_eq!(
        serde_json::to_value(item).unwrap(),
        legacy,
        "an item without piped text serializes as a log from before the field does"
    );

    let with_piped = serde_json::json!({"text": "review this", "piped": DIFF});
    let item: UserItem = serde_json::from_value(with_piped.clone()).unwrap();
    assert_eq!(item.piped().unwrap().as_str(), DIFF);
    assert_eq!(serde_json::to_value(item).unwrap(), with_piped);
}

#[test]
fn a_user_item_refuses_an_invalid_piped_field_when_decoded() {
    for bad in [
        "a".repeat(crate::input_limits::MAX_PIPED_TEXT_BYTES + 1),
        String::new(),
    ] {
        let json = serde_json::json!({"text": "review", "piped": bad});
        assert!(
            serde_json::from_value::<UserItem>(json).is_err(),
            "{:?} must be refused",
            bad.chars().take(4).collect::<String>()
        );
    }
}

#[test]
fn a_stored_session_with_an_oversized_piped_field_does_not_load() {
    let now = Utc::now();
    let json = serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::new_v4(),
        "turns": [{
            "User": {
                "id": Uuid::new_v4(),
                "started_at": now,
                "ended_at": now,
                "items": [{
                    "text": "review this",
                    "piped": "é".repeat(crate::input_limits::MAX_PIPED_TEXT_BYTES / 2 + 1),
                }],
                "tool_items": [],
                "status": "Done"
            }
        }]
    });
    assert!(Session::from_json_for_test(&json.to_string()).is_err());
}

#[test]
fn creating_and_joining_a_user_turn_keep_piped_text_out_of_the_turns_text() {
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("review this", DIFF))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn, piped_message("and the tests", "SECOND"))
    })
    .unwrap();

    let user = session.user_turn(turn).unwrap();
    assert_eq!(user.text(), "review this\n\nand the tests");
    assert_eq!(
        user.items()
            .iter()
            .map(|item| item.piped().map(PipedText::as_str))
            .collect::<Vec<_>>(),
        [Some(DIFF), Some("SECOND")]
    );
}

#[test]
fn a_restoration_never_holds_piped_text() {
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(piped_message("review this", DIFF))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.reject_user_turn(turn)).unwrap();

    assert_eq!(
        session.pending_restorations()[0].items,
        vec!["review this".to_string()]
    );
}

#[test]
fn the_wire_form_of_a_tool_response_is_unchanged_by_piped_text() {
    let plain = Action::ToolResponse {
        tool_item_id: Uuid::nil(),
        response: Box::new(UserMessage::new("yes")),
    };
    let with_piped = Action::ToolResponse {
        tool_item_id: Uuid::nil(),
        response: Box::new(piped_message("yes", DIFF)),
    };
    let wire = serde_json::json!({
        "ToolResponse": {
            "tool_item_id": Uuid::nil(),
            "response": { "content": "yes", "skill_request": null }
        }
    });

    assert_eq!(serde_json::to_value(&plain).unwrap(), wire);
    assert_eq!(
        serde_json::to_value(&with_piped).unwrap(),
        wire,
        "piped text stays out of the wire form"
    );
    assert_eq!(serde_json::from_value::<Action>(wire).unwrap(), plain);
}
