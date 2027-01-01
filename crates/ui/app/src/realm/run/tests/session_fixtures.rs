use super::*;
use miso_core::types::{AssistantTurnStatus, InterruptCause};

/// A shell call waiting for approval, as a snapshot carries it.
pub(super) fn awaiting_item(
    id: uuid::Uuid,
    title: &str,
    details: serde_json::Value,
    shell: Option<miso_core::tool::ShellApproval>,
) -> Item {
    Item::Tool(
        ToolItem::fixture_gated(
            "shell",
            "{}",
            ToolItemStatus::AwaitingApproval,
            serde_json::json!({}),
            miso_core::tool::ApprovalRequest {
                subject: shell.map_or(
                    miso_core::tool::ApprovalSubject::Other,
                    miso_core::tool::ApprovalSubject::Shell,
                ),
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
        Some(miso_core::types::AgentColor::Purple),
        "Reviewing Authentication".into(),
    )
}

pub(super) fn viewport_child_labeled(
    root: &Session,
    name: &str,
    color: Option<miso_core::types::AgentColor>,
    label: String,
) -> Session {
    Session::delegated(
        Default::default(),
        miso_core::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            name.into(),
            color,
            miso_core::types::DelegatedAssignment {
                provenance: miso_core::types::AssignmentProvenance::DelegatingAssistant,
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
        Some(miso_core::tool::ShellApproval {
            command: "cargo publish --dry-run".into(),
            offer: propose.iter().map(|text| permission_rule(text)).collect(),
            justification: None,
        }),
    )]
}

pub(super) fn permission_rule(text: &str) -> miso_core::shell_permissions::PermissionRule {
    miso_core::shell_permissions::PermissionRule::try_from(text.to_owned()).unwrap()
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

/// Moves the Assistant Turn at `index` of `session` to `status`, keeping it the same turn.
pub(super) fn set_turn_status(session: &mut Session, index: usize, status: TurnStatus) {
    let ended_at = timestamp();
    let cause = InterruptCause::default();
    if let Turn::Assistant(assistant) = &mut session.turns_mut_for_test()[index] {
        assistant.set_status_for_test(match status {
            TurnStatus::Streaming => AssistantTurnStatus::Streaming,
            TurnStatus::AwaitingToolResponse => AssistantTurnStatus::AwaitingToolResponse,
            TurnStatus::Finalized => AssistantTurnStatus::Finalized { ended_at },
            TurnStatus::Interrupted => AssistantTurnStatus::Interrupted { ended_at, cause },
        });
    }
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
    use miso_core::todo::{TodoItem, TodoStatus};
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

pub(super) fn streaming_root() -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("par", TurnStatus::Streaming));
    session
}
