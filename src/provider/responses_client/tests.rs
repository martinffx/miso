use super::*;
use crate::agent::projection::PromptTurn;
use crate::agent::types::Effort;
use crate::prompt::SystemContext;
use crate::provider::types::{ProviderReasoningItem, StopReason};
use serde_json::Value;

fn test_policy() -> ResponsesBackendPolicy {
    ResponsesBackendPolicy {
        provider_label: "OpenAI".to_string(),
        backend_label: "api".to_string(),
        responses_url: "https://api.openai.com/v1/responses".to_string(),
        normalize_model: |model| model.strip_prefix("openai/").unwrap_or(model).to_string(),
        default_instructions: || None,
        request_headers: |_session_id| Ok(HeaderMap::new()),
        auto_reasoning_continuity: true,
        model_not_found: None,
    }
}

fn projection(system_context: &str, turns: Vec<PromptTurn>) -> PromptProjection {
    PromptProjection::new(SystemContext::from_prompt_body(system_context), turns)
        .with_tool_definitions(
            crate::agent::projection::test_registry()
                .definitions()
                .cloned()
                .collect(),
        )
}

fn input_message(item: &ResponsesInputItem) -> &ResponsesInputMessage {
    let ResponsesInputItem::Message(message) = item else {
        panic!("expected message input item");
    };
    message
}

mod closing_message;
mod request_building;
mod request_trace;
mod response_event_parsing;
mod sse_decoding;
mod stream_failures;
mod tool_definitions;
