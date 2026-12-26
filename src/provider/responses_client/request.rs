use super::ResponsesBackendPolicy;
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::types::{CallSettings, Effort};
use crate::config::ProviderDefinition;
use crate::provider::http_errors::request_error;
use crate::provider::types::ProviderError;
use reqwest::Response;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest_middleware::ClientWithMiddleware;
use serde::Serialize;
use serde_json::{Map, Value};
use uuid::Uuid;

/// The top-level keys Miso sets in a Responses request body; a configured profile's `body`
/// table may not set any of them.
pub(crate) const RESPONSES_BODY_FIELDS: [&str; 8] = [
    "model",
    "input",
    "stream",
    "store",
    "instructions",
    "reasoning",
    "include",
    "tools",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesRequest {
    pub(crate) model: String,
    pub(crate) input: Vec<ResponsesInputItem>,
    pub(crate) stream: bool,
    pub(crate) store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning: Option<ResponsesReasoning>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) include: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) tools: Vec<ResponsesToolDefinition>,
    #[serde(flatten)]
    pub(crate) extra_body: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesReasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) effort: Option<ResponsesReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ResponsesReasoningEffort {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub(crate) enum ResponsesInputItem {
    Message(ResponsesInputMessage),
    Reasoning(ResponsesReasoningItem),
    FunctionCall(ResponsesFunctionCall),
    FunctionCallOutput(ResponsesFunctionCallOutput),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesInputMessage {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) role: String,
    pub(crate) content: Vec<ResponsesContentPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesReasoningItem {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<String>,
    pub(crate) summary: Vec<ResponsesReasoningSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) content: Option<Vec<ResponsesReasoningContent>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) encrypted_content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesFunctionCall {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesFunctionCallOutput {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) call_id: String,
    pub(crate) output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ResponsesToolDefinition {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) parameters: Value,
    /// Always sent: left out, OpenAI may turn strict mode on, which makes every argument required.
    pub(crate) strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ResponsesReasoningSummary {
    SummaryText { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ResponsesReasoningContent {
    ReasoningText { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ResponsesContentPart {
    InputText { text: String },
    OutputText { text: String },
}

pub(crate) fn build_request(
    projection: &PromptProjection,
    settings: &CallSettings,
    policy: &ResponsesBackendPolicy,
) -> ResponsesRequest {
    let mut input: Vec<_> = projection
        .turns()
        .iter()
        .filter_map(prompt_turn_to_message)
        .collect();
    if let Some(text) = projection.runtime_checklist_message() {
        input.push(ResponsesInputItem::Message(ResponsesInputMessage {
            kind: "message",
            role: "user".into(),
            content: vec![ResponsesContentPart::InputText { text }],
        }));
    }
    let model = (policy.normalize_model)(settings.model.model());
    let needs_reasoning_continuity =
        policy.auto_reasoning_continuity && is_known_reasoning_model(&model);
    let reasoning =
        (settings.reasoning_effort.is_some() || needs_reasoning_continuity).then(|| {
            ResponsesReasoning {
                effort: settings.reasoning_effort.map(|effort| match effort {
                    Effort::Low => ResponsesReasoningEffort::Low,
                    Effort::Medium => ResponsesReasoningEffort::Medium,
                    Effort::High => ResponsesReasoningEffort::High,
                }),
                summary: Some("auto"),
            }
        });
    let include = if reasoning.is_some() {
        vec!["reasoning.encrypted_content".to_string()]
    } else {
        Vec::new()
    };
    let tools = projection
        .tool_definitions()
        .iter()
        .map(|definition| ResponsesToolDefinition {
            kind: "function",
            name: definition.name.clone(),
            description: definition.description.clone(),
            parameters: definition.parameters.clone(),
            strict: false,
        })
        .collect();

    ResponsesRequest {
        model,
        input,
        stream: true,
        store: false,
        instructions: compose_instructions(
            (policy.default_instructions)(),
            projection.system_context().rendered(),
        ),
        reasoning,
        include,
        tools,
        extra_body: Map::new(),
    }
}

fn is_known_reasoning_model(model: &str) -> bool {
    let model = model.strip_prefix("openai/").unwrap_or(model);
    model.starts_with("gpt-5")
        || model.starts_with("gpt-6")
        || model.starts_with('o')
        || model.contains("codex")
}

fn compose_instructions(default: Option<String>, system_context: &str) -> Option<String> {
    let default = default
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let system_context = system_context.trim();

    match (default, system_context.is_empty()) {
        (Some(default), false) => Some(format!("{default}\n\n{system_context}")),
        (Some(default), true) => Some(default),
        (None, false) => Some(system_context.to_string()),
        (None, true) => None,
    }
}

fn prompt_turn_to_message(prompt_turn: &PromptTurn) -> Option<ResponsesInputItem> {
    Some(match prompt_turn {
        PromptTurn::User { content } => ResponsesInputItem::Message(ResponsesInputMessage {
            kind: "message",
            role: "user".to_string(),
            content: vec![ResponsesContentPart::InputText {
                text: content.clone(),
            }],
        }),
        PromptTurn::Assistant { content } => ResponsesInputItem::Message(ResponsesInputMessage {
            kind: "message",
            role: "assistant".to_string(),
            content: vec![ResponsesContentPart::OutputText {
                text: content.clone(),
            }],
        }),
        PromptTurn::Reasoning {
            provider_id,
            summaries,
            content,
            encrypted_content,
        } => ResponsesInputItem::Reasoning(ResponsesReasoningItem {
            kind: "reasoning",
            id: provider_id.clone(),
            summary: summaries
                .iter()
                .map(|text| ResponsesReasoningSummary::SummaryText { text: text.clone() })
                .collect(),
            content: (!content.is_empty()).then(|| {
                content
                    .iter()
                    .map(|text| ResponsesReasoningContent::ReasoningText { text: text.clone() })
                    .collect()
            }),
            encrypted_content: encrypted_content.clone(),
        }),
        PromptTurn::ToolCall {
            call_id,
            name,
            arguments,
        } => ResponsesInputItem::FunctionCall(ResponsesFunctionCall {
            kind: "function_call",
            call_id: call_id.clone(),
            name: name.clone(),
            arguments: arguments.clone(),
        }),
        PromptTurn::ToolOutput { call_id, output } => {
            ResponsesInputItem::FunctionCallOutput(ResponsesFunctionCallOutput {
                kind: "function_call_output",
                call_id: call_id.clone(),
                output: output.clone(),
            })
        }
        // For a History Replay only: these requests leave a stopped reply's calls out.
        PromptTurn::Stopped { .. } => return None,
    })
}

pub(crate) async fn send_request(
    client: &ClientWithMiddleware,
    policy: &ResponsesBackendPolicy,
    session_id: Uuid,
    extra_headers: &[(HeaderName, HeaderValue)],
    request: &ResponsesRequest,
) -> Result<Response, ProviderError> {
    let backend_headers = (policy.request_headers)(session_id)?;
    let mut headers = ProviderDefinition::resolve_extra_headers(extra_headers, session_id);
    for (name, value) in &backend_headers {
        headers.insert(name.clone(), value.clone());
    }
    // Miso's own headers are set after the extra headers and win over them.
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    // The body only, built only when asked for: the headers hold the credentials.
    if tracing::enabled!(tracing::Level::TRACE) {
        tracing::trace!(
            body = %serde_json::to_string(request).unwrap_or_default(),
            "provider request"
        );
    }
    client
        .post(&policy.responses_url)
        .headers(headers)
        .json(request)
        .send()
        .await
        .map_err(request_error)
}
