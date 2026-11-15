use super::*;

#[test]
fn user_turn_text_joins_user_items_with_blank_lines() {
    let user = UserTurn {
        id: Uuid::new_v4(),
        started_at: Utc::now(),
        ended_at: Utc::now(),
        items: arcs(vec![
            UserItem {
                skill_request: None,
                text: "hello".to_string(),
            },
            UserItem {
                skill_request: None,
                text: " world".to_string(),
            },
        ]),
        tool_items: imbl::Vector::new(),
        status: UserTurnStatus::Done,
    };

    assert_eq!(user.text(), "hello\n\n world");
}

#[test]
fn append_response_text_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello")],
        )]),
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
}

#[test]
fn append_response_text_creates_new_response_after_non_response_items() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![
                response_item("hello"),
                Item::Tool(ToolItem::fixture(
                    "bash",
                    "pwd",
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "/tmp".to_string(),
                    )),
                )),
            ],
        )]),
        ..Session::default()
    };

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
    assert!(matches!(
        assistant.items.last().map(|item| &**item),
        Some(Item::Response(_))
    ));
    assert!(matches!(
        assistant
            .items
            .iter()
            .map(|item| &**item)
            .collect::<Vec<_>>()[..],
        [Item::Response(_), Item::Tool(_), Item::Response(_)]
    ));
}

#[test]
fn append_reasoning_summary_delta_creates_and_appends_distinct_reasoning_item() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.append_reasoning_summary_delta(Some("rs_1".to_string()), "I ");
    session.append_response_text("answer");
    session.append_reasoning_summary_delta(Some("rs_2".to_string()), "think");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "answer");
    assert_eq!(assistant.items.len(), 3);
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "I ");
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    let Item::Response(response) = &*assistant.items[1] else {
        panic!("expected response item");
    };
    assert_eq!(response.text, "answer");
    let Item::Reasoning(reasoning) = &*assistant.items[2] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "think");
}

#[test]
fn append_reasoning_summary_delta_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello"), reasoning_item("I")],
        )]),
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_reasoning_summary_delta(None, " think");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[1] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "I think");
    assert_eq!(assistant.response_text(), "hello");
}

#[test]
fn start_reasoning_item_creates_empty_running_reasoning_item() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(reasoning.status, ReasoningItemStatus::Running);
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    assert!(reasoning.summary.is_empty());
}

#[test]
fn start_reasoning_item_deduplicates_running_provider_id() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));
    session.start_reasoning_item(Some("rs_1".to_string()));

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };

    assert_eq!(assistant.items.len(), 1);
}

#[test]
fn append_reasoning_summary_delta_updates_started_reasoning_by_provider_id() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));
    session.append_response_text("answer");
    session.append_reasoning_summary_delta(Some("rs_1".to_string()), "checked");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(assistant.items.len(), 2);
    assert_eq!(reasoning.summary, "checked");
}

#[test]
fn complete_reasoning_item_stores_encrypted_content_for_replay() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.complete_reasoning_item(
        Some("rs_1".to_string()),
        vec!["summary".to_string()],
        vec!["visible".to_string()],
        Some("encrypted".to_string()),
    );

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(reasoning.status, ReasoningItemStatus::Completed);
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    assert_eq!(reasoning.summary, "summary");
    assert_eq!(reasoning.content, vec!["visible".to_string()]);
    assert_eq!(reasoning.encrypted_content.as_deref(), Some("encrypted"));
    assert!(reasoning.started_at.is_some());
    assert!(reasoning.ended_at.is_some());
}
