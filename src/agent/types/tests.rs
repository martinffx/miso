use super::tool_item::{ToolItemLifecycle, ToolPreparation};
use super::*;
use chrono::Duration;

mod asked_questions;
mod assistant_turn_deciders;
mod assistant_turns;
mod delegation_transitions;
mod mcp_rules;
mod reasoning_settling;
mod session_basics;
mod session_deciders;
mod session_settings;
mod session_validation;
mod shell_lifecycle;
mod shell_rules;
mod skill_requests;
mod streamed_text_and_reasoning;
mod structural_sharing;
mod tool_approvals;
mod tool_deciders;
mod tool_items;
mod turn_order_replay;
mod user_shell_calls;
mod user_turn_batches;
mod user_turn_deciders;
mod user_turn_transitions;

fn arcs<T: Clone>(values: Vec<T>) -> imbl::Vector<Arc<T>> {
    values.into_iter().map(Arc::new).collect()
}

fn user_turn(status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(
        Uuid::new_v4(),
        Utc::now(),
        &["hello"],
        status,
    ))
}

fn session_json_with_user_tool_item(tool_item: &ToolItem) -> serde_json::Value {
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

fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
    let started_at = Utc::now();
    Turn::Assistant(AssistantTurn::for_test(status, started_at, items))
}

fn response_item(text: &str) -> Item {
    Item::Response(ResponseItem {
        id: Uuid::new_v4(),
        text: text.into(),
    })
}

fn tool_item(status: ToolItemStatus, output: Option<&str>) -> (ItemId, Item) {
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

fn provider_tool_item(call_id: &str) -> Item {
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

fn reasoning_item(text: &str) -> Item {
    Item::Reasoning(ReasoningItem::new(text, ReasoningItemStatus::Running))
}

fn user_turn_items(turn: &Turn) -> Option<Vec<&str>> {
    turn.as_user()
        .map(|user| user.items().iter().map(|item| item.text()).collect())
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

fn delegated_session() -> Session {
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

fn gate_request() -> crate::miso_core::tool::GateRequest {
    crate::miso_core::tool::GateRequest {
        arguments: serde_json::json!({"command":"pwd"}),
        approval: Some(crate::miso_core::tool::ApprovalRequest {
            subject: crate::miso_core::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    }
}

const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

fn session_asking(input: &str) -> (Session, ItemId) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_q", "call_q", "question", input)
    })
    .unwrap();
    apply_decider(&mut session, |s| s.ask_provider_question(id)).unwrap();
    (session, id)
}

#[test]
fn session_events_commands_and_settings_stay_within_their_size_class() {
    assert!(
        std::mem::size_of::<crate::agent::types::event::SessionEvent>() <= 256,
        "SessionEvent grew past its size class"
    );
    assert!(
        std::mem::size_of::<crate::agent::protocol::Command>() <= 128,
        "Command grew past its size class"
    );
    assert!(
        std::mem::size_of::<CallSettings>() <= 48,
        "CallSettings grew past its size class"
    );
}
