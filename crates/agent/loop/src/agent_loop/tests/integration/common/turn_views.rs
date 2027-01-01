use super::*;

/// A user turn is waiting for the model: ready, or already picked for the next provider call.
/// The loop moves a ready turn on at once, so the view may show either.
pub(crate) fn has_unanswered_user_turn(session: &Session) -> bool {
    session.has_ready_user_turn() || session.has_submitting_user_turn()
}

pub(crate) fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

pub(crate) fn assistant_turn_text(turn: &Turn) -> Option<String> {
    turn.as_assistant()
        .map(|assistant| assistant.response_text())
}

pub(crate) fn assistant_reasoning_text(turn: &Turn) -> Option<String> {
    turn.as_assistant().map(|assistant| {
        assistant
            .items()
            .iter()
            .filter_map(|item| match &**item {
                miso_core::types::Item::Reasoning(reasoning) => Some(reasoning.text()),
                miso_core::types::Item::External(_)
                | miso_core::types::Item::Response(_)
                | miso_core::types::Item::Tool(_) => None,
            })
            .collect()
    })
}

pub(crate) fn assistant_reasoning_encrypted_content(turn: &Turn) -> Option<&str> {
    turn.as_assistant()?
        .items()
        .iter()
        .find_map(|item| match &**item {
            miso_core::types::Item::Reasoning(reasoning) => reasoning.encrypted_content(),
            miso_core::types::Item::External(_)
            | miso_core::types::Item::Response(_)
            | miso_core::types::Item::Tool(_) => None,
        })
}

pub(crate) fn assistant_turn_status(turn: &Turn) -> Option<TurnStatus> {
    turn.as_assistant().map(|assistant| assistant.status())
}

pub(crate) fn assistant_turn_ended_at(turn: &Turn) -> Option<Option<chrono::DateTime<Utc>>> {
    turn.as_assistant().map(|assistant| assistant.ended_at())
}

pub(crate) fn provider_tool_items(turn: &Turn) -> Vec<&miso_core::types::ToolItem> {
    turn.as_assistant()
        .map(|assistant| {
            assistant
                .items()
                .iter()
                .filter_map(|item| match &**item {
                    miso_core::types::Item::Tool(tool) => Some(tool),
                    miso_core::types::Item::External(_)
                    | miso_core::types::Item::Response(_)
                    | miso_core::types::Item::Reasoning(_) => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `count` `write` calls, for a loop whose `write` is `HeldWrite`: each one is admitted and waits
/// for the loop to cancel it rather than settling on its own.
pub(crate) fn held_write_events(count: usize) -> Vec<ProviderEvent> {
    let mut events = Vec::with_capacity(count * 2);
    for index in 0..count {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: format!("write_{index}"),
            call_id: format!("call_write_{index}"),
            name: "write".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: format!("write_{index}"),
            arguments: serde_json::json!({"path": "shared.txt", "content": format!("{index}")})
                .to_string(),
        });
    }
    events
}

pub(crate) fn provider_tools_are_terminal(
    session: &Session,
    turn_index: usize,
    count: usize,
) -> bool {
    session.turns().get(turn_index).is_some_and(|turn| {
        let tools = provider_tool_items(turn);
        tools.len() == count
            && tools.iter().all(|tool| {
                matches!(
                    tool.status(),
                    ToolItemStatus::Completed
                        | ToolItemStatus::Failed
                        | ToolItemStatus::Cancelled
                        | ToolItemStatus::Interrupted
                )
            })
    })
}

pub(crate) fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}

/// The output of a provider tool item, when it has settled with one.
pub(crate) fn tool_output(session: &Session, tool_item_id: ItemId) -> Option<&str> {
    session
        .provider_tool_item(tool_item_id)
        .and_then(|tool| tool.output())
}
