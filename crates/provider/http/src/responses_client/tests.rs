use super::*;
use crate::test_support::test_policy;
use miso_core::projection::PromptTurn;
use miso_core::prompt::SystemContext;
use miso_core::provider::types::{ProviderReasoningItem, StopReason};
use miso_core::types::Effort;
use serde_json::Value;

fn projection(system_context: &str, turns: Vec<PromptTurn>) -> PromptProjection {
    PromptProjection::new(SystemContext::from_prompt_body(system_context), turns)
        .with_tool_definitions(crate::test_tools())
}

fn input_message(item: &ResponsesInputItem) -> &ResponsesInputMessage {
    let ResponsesInputItem::Message(message) = item else {
        panic!("expected message input item");
    };
    message
}

mod request_building;
mod request_trace;
mod response_event_parsing;
mod sse_decoding;
mod stream_failures;
mod tool_definitions;
