use super::*;

/// A shell call waiting for approval, as a snapshot carries it.
pub(super) fn awaiting_item(
    id: uuid::Uuid,
    title: &str,
    details: serde_json::Value,
    shell: Option<crate::tool::ShellApproval>,
) -> Item {
    Item::Tool(
        ToolItem::fixture_gated(
            "shell",
            "{}",
            ToolItemStatus::AwaitingApproval,
            serde_json::json!({}),
            crate::tool::ApprovalRequest {
                shell,
                title: title.into(),
                details,
            },
        )
        .with_id(id),
    )
}

pub(super) fn simple_call(id: uuid::Uuid, title: &str) -> Item {
    awaiting_item(id, title, serde_json::json!({}), None)
}

/// `session` with a completed response whose `items` wait for the user.
pub(super) fn session_awaiting(mut session: Session, items: Vec<Item>) -> Session {
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::AwaitingToolResponse,
        items,
    ));
    session
}

pub(super) fn viewport_child(root: &Session, name: &str) -> Session {
    viewport_child_labeled(
        root,
        name,
        Some(crate::agent::types::AgentColor::Purple),
        "Reviewing Authentication".into(),
    )
}

pub(super) fn viewport_child_labeled(
    root: &Session,
    name: &str,
    color: Option<crate::agent::types::AgentColor>,
    label: String,
) -> Session {
    Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            name.into(),
            color,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            label,
        ),
    )
}

pub(super) fn proposing_batch(item: uuid::Uuid, propose: &[&str]) -> Vec<Item> {
    vec![awaiting_item(
        item,
        "Run shell command",
        serde_json::json!({
            "command": "cargo publish --dry-run",
            "timeout_ms": 1000,
            "workspace_root": "/workspace",
            "shell": "/bin/sh",
        }),
        Some(crate::tool::ShellApproval {
            command: "cargo publish --dry-run".into(),
            offer: propose.iter().map(|text| permission_rule(text)).collect(),
        }),
    )]
}

pub(super) fn permission_rule(text: &str) -> crate::agent::shell_permissions::PermissionRule {
    crate::agent::shell_permissions::PermissionRule::try_from(text.to_owned()).unwrap()
}

pub(super) fn user_turn(text: &str) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        timestamp(),
        &[text],
        UserTurnStatus::Done,
    ))
}

pub(super) fn assistant_turn(text: &str, status: TurnStatus) -> Turn {
    assistant_turn_with_items(status, vec![Item::Response(ResponseItem::for_test(text))])
}

pub(super) fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

pub(super) fn assistant_turn_with_thinking(
    thinking: &str,
    response: &str,
    status: TurnStatus,
) -> Turn {
    assistant_turn_with_items(
        status,
        vec![
            Item::Reasoning(ReasoningItem::new(thinking, ReasoningItemStatus::Running)),
            Item::Response(ResponseItem::for_test(response)),
        ],
    )
}

pub(super) fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

pub(super) fn todo_session(count: usize) -> Session {
    use crate::agent::todo::{TodoItem, TodoStatus};
    Session::with_todos_for_test(
        (0..count)
            .map(|index| TodoItem {
                content: format!("Task {index:02}: {}", "description ".repeat(10)),
                status: if index == 0 {
                    TodoStatus::InProgress
                } else {
                    TodoStatus::Todo
                },
            })
            .collect(),
    )
}

/// A `question` call waiting for the user's answer.
pub(super) fn asked_item(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[{"id":"a","question":"Choose language", "options":[{"label":"Rust"}]}]}).to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

/// A `question` call with two questions, "a" and "b", waiting for the user's answer.
pub(super) fn asked_two_questions(tool_item_id: uuid::Uuid) -> Item {
    let input = serde_json::json!({"questions":[
        {"id":"a","question":"Choose language","options":[{"label":"Rust"},{"label":"Go"}]},
        {"id":"b","question":"Choose editor","options":[{"label":"Vim"}]},
    ]})
    .to_string();
    Item::Tool(ToolItem::fixture_asked(input).with_id(tool_item_id))
}

pub(super) fn streaming_root() -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("par", TurnStatus::Streaming));
    session
}
