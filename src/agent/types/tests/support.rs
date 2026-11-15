use super::*;

pub(super) fn arcs<T: Clone>(values: Vec<T>) -> imbl::Vector<Arc<T>> {
    values.into_iter().map(Arc::new).collect()
}

pub(super) fn user_turn(status: UserTurnStatus) -> Turn {
    let now = Utc::now();
    Turn::User(UserTurn {
        id: Uuid::new_v4(),
        started_at: now,
        ended_at: now,
        items: arcs(vec![UserItem {
            skill_request: None,
            text: "hello".to_string(),
        }]),
        tool_items: imbl::Vector::new(),
        status,
    })
}

pub(super) fn session_json_with_user_tool_item(tool_item: &ToolItem) -> serde_json::Value {
    let now = Utc::now();
    serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::new_v4(),
        "todos": [],
        "turns": [{
            "User": {
                "id": Uuid::new_v4(),
                "started_at": now,
                "ended_at": now,
                "items": [{ "text": "hello" }],
                "tool_items": [tool_item],
                "status": "Ready"
            }
        }]
    })
}

pub(super) fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
    let started_at = Utc::now();
    Turn::Assistant(AssistantTurn {
        id: Uuid::new_v4(),
        started_at,
        items: arcs(items),
        status: status.at(started_at),
    })
}

pub(super) fn response_item(text: &str) -> Item {
    Item::Response(ResponseItem {
        id: Uuid::new_v4(),
        text: text.into(),
    })
}

pub(super) fn tool_item(status: ToolItemStatus, output: Option<&str>) -> (ItemId, Item) {
    let output = output
        .map(str::to_string)
        .map(|text| crate::agent::types::fixture_tool_result(status, text));
    let tool = ToolItem::fixture("approval", "Need approval?", status, output);
    (tool.id, Item::Tool(tool))
}

pub(super) fn user_read_tool_item(call_id: &str) -> ToolItem {
    ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(crate::agent::types::fixture_tool_result(
            ToolItemStatus::Completed,
            "done".to_string(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context(call_id.to_string()))
}

pub(super) fn provider_tool_item(call_id: &str) -> Item {
    Item::Tool(
        ToolItem::fixture(
            "read",
            "{}",
            ToolItemStatus::Completed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "done".to_string(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", call_id.to_string())),
    )
}

pub(super) fn reasoning_item(text: &str) -> Item {
    Item::Reasoning(ReasoningItem::new(text, ReasoningItemStatus::Running))
}

pub(super) fn user_turn_items(turn: &Turn) -> Option<Vec<&str>> {
    turn.as_user()
        .map(|user| user.items.iter().map(|item| item.text.as_str()).collect())
}

pub(super) fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

pub(super) fn delegated_session() -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

pub(super) fn gate_request() -> crate::tool::GateRequest {
    crate::tool::GateRequest {
        arguments: serde_json::json!({"command":"pwd"}),
        approval: Some(crate::tool::ApprovalRequest {
            shell: None,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    }
}

pub(super) const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

pub(super) fn session_asking(input: &str) -> (Session, ItemId) {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("fc_q", "call_q", "question", input)
        .unwrap();
    session.ask_provider_question(id).unwrap();
    (session, id)
}
