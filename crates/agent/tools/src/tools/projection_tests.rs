//! Prompt Projection tests that need real tools: the registry's definitions and a Shell Call's
//! result.

use crate::tools::{prompt_projection_for_pending_call_with_instructions, test_registry};
use chrono::{DateTime, Utc};
use miso_core::config::ToolLimits;
use miso_core::instructions::InstructionSet;
use miso_core::projection::*;
use miso_core::prompt::PromptMode;
use miso_core::types::{
    AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Session, SummaryTurn,
    ToolItem, ToolItemOrigin, ToolItemStatus, Turn, TurnStatus, UserTurn, UserTurnStatus,
    apply_certain_decider, apply_decider, apply_start_assistant_turn,
};
use std::num::NonZeroUsize;
use std::sync::Arc;
use uuid::Uuid;

fn skill_snapshot(name: &str, directory: &str, body: &str, args: &str, assistant: bool) -> Turn {
    let mut turn = snapshot_turn("unused", None, body, UserTurnStatus::Done);
    let Turn::User(user) = &mut turn else {
        unreachable!()
    };
    let tool = Arc::make_mut(&mut user.tool_items_mut_for_test()[0]);
    tool.name = "skill".into();
    tool.set_input_for_test(serde_json::json!({"name":name,"arguments":args}).to_string());
    tool.source_sha256 = Some(miso_core::hash::sha256_hex(body));
    tool.lifecycle = tool
        .lifecycle
        .settled(miso_core::tool::ToolResult::from_execution(
            Ok(miso_core::tool::ToolOutput {
                text: body.into(),
                data: Some(Box::new(
                    serde_json::json!({"name":name,"base_directory":directory,"arguments":args}),
                )),
                source_sha256: tool.source_sha256.clone(),
                ui: None,
            }),
            true,
        ))
        .unwrap();
    if assistant {
        assistant_turn(TurnStatus::Finalized, vec![Item::Tool(tool.clone())])
    } else {
        turn
    }
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn user_turn(text: &str, status: UserTurnStatus) -> Turn {
    user_turn_with_items(&[text], status)
}

fn user_turn_with_items(items: &[&str], status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(
        Uuid::new_v4(),
        timestamp(),
        items,
        status,
    ))
}

fn response_item(text: &str) -> Item {
    Item::Response(ResponseItem::for_test(text))
}

fn reasoning_item(summary: &str, encrypted_content: Option<&str>) -> Item {
    Item::Reasoning(
        ReasoningItem::new(summary, ReasoningItemStatus::Completed)
            .with_provider_id("rs_1")
            .with_encrypted_content(encrypted_content),
    )
}

fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

fn snapshot_turn(path: &str, hash: Option<&str>, output: &str, status: UserTurnStatus) -> Turn {
    let Turn::User(user) = user_turn(&format!("use @{path}"), status) else {
        unreachable!()
    };
    let mut tool = ToolItem::fixture(
        "read",
        serde_json::to_string(&miso_core::tool::ReadArguments::new(path)).unwrap(),
        ToolItemStatus::Completed,
        Some(miso_core::types::fixture_tool_result(
            ToolItemStatus::Completed,
            output.to_string(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context(Uuid::new_v4().to_string()));
    if let Some(hash) = hash {
        tool = tool.with_source_sha256(hash);
    }
    Turn::User(user.with_tool_item(tool))
}

mod prompt_projection;
mod registry_context;
mod user_shell_calls;
