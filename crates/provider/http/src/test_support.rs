//! The request bodies a Provider Call would send, for tests that drive the real loop.

use crate::responses_client::{ResponsesBackendPolicy, ResponsesClient};
use miso_core::projection::PromptProjection;
use miso_core::types::CallSettings;
use reqwest::header::HeaderMap;
use serde_json::Value;

pub(crate) fn test_policy() -> ResponsesBackendPolicy {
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

/// The body of a Responses request for `projection`.
pub fn responses_body(projection: &PromptProjection, settings: &CallSettings) -> Value {
    let request = ResponsesClient::new(test_policy()).build_request(projection, settings);
    serde_json::to_value(request).expect("a request serializes")
}

/// The body of a Chat Completions request for `projection`.
pub fn chat_body(projection: &PromptProjection, settings: &CallSettings) -> Value {
    let request = crate::chat_client::build_request(projection, settings, false);
    serde_json::to_value(request).expect("a request serializes")
}
