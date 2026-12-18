use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::types::CallSettings;
use serde::Serialize;
use serde_json::{Map, Value};

/// The top-level keys Miso sets in a Chat Completions request body; a configured profile's
/// `body` table may not set any of them.
pub(crate) const CHAT_OWNED_BODY_FIELDS: [&str; 5] =
    ["model", "messages", "stream", "tools", "stream_options"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ChatRequest {
    pub(super) model: String,
    pub(super) stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stream_options: Option<ChatStreamOptions>,
    pub(super) messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) tools: Vec<ChatTool>,
    #[serde(flatten)]
    pub(super) extra_body: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ChatStreamOptions {
    pub(super) include_usage: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub(super) enum ChatMessage {
    System {
        content: String,
    },
    User {
        content: String,
    },
    Assistant {
        content: String,
    },
    /// An assistant message carrying exactly one tool call; `content` is `null` without text.
    #[serde(rename = "assistant")]
    AssistantToolCall {
        content: Option<String>,
        #[serde(rename = "tool_calls", serialize_with = "one_tool_call")]
        tool_call: ChatToolCall,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

fn one_tool_call<S: serde::Serializer>(call: &ChatToolCall, s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq([call])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ChatToolCall {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: &'static str,
    pub(super) function: ChatCalledFunction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ChatCalledFunction {
    pub(super) name: String,
    pub(super) arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ChatTool {
    #[serde(rename = "type")]
    pub(super) kind: &'static str,
    pub(super) function: ChatFunctionDefinition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct ChatFunctionDefinition {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) parameters: Value,
}

/// Builds the Chat Completions request for `projection`.
///
/// `Reasoning` turns are dropped (Chat Completions has no replayable reasoning). Each `ToolCall`
/// becomes its own assistant message; an assistant text message immediately before it is absorbed
/// as that message's content. The runtime checklist is appended as the final user message, with
/// the same text the Responses request carries.
pub(crate) fn build_request(projection: &PromptProjection, settings: &CallSettings) -> ChatRequest {
    let mut messages = Vec::new();
    let system = projection.system_context().rendered().trim();
    if !system.is_empty() {
        messages.push(ChatMessage::System {
            content: system.to_string(),
        });
    }
    for turn in projection.turns() {
        match turn {
            // A stopped reply's calls are for a History Replay only; these requests leave them out.
            PromptTurn::Reasoning { .. } | PromptTurn::Stopped { .. } => {}
            PromptTurn::User { content } => messages.push(ChatMessage::User {
                content: content.clone(),
            }),
            PromptTurn::Assistant { content } => messages.push(ChatMessage::Assistant {
                content: content.clone(),
            }),
            PromptTurn::ToolCall {
                call_id,
                name,
                arguments,
            } => {
                let content = match messages.pop() {
                    Some(ChatMessage::Assistant { content }) => Some(content),
                    Some(other) => {
                        messages.push(other);
                        None
                    }
                    None => None,
                };
                messages.push(ChatMessage::AssistantToolCall {
                    content,
                    tool_call: ChatToolCall {
                        id: call_id.clone(),
                        kind: "function",
                        function: ChatCalledFunction {
                            name: name.clone(),
                            arguments: arguments.clone(),
                        },
                    },
                });
            }
            PromptTurn::ToolOutput { call_id, output } => messages.push(ChatMessage::Tool {
                tool_call_id: call_id.clone(),
                content: output.clone(),
            }),
        }
    }
    messages.push(ChatMessage::User {
        content: projection.runtime_checklist_message(),
    });

    ChatRequest {
        model: settings.model.model().to_string(),
        stream: true,
        stream_options: Some(ChatStreamOptions {
            include_usage: true,
        }),
        messages,
        tools: projection
            .tool_definitions()
            .iter()
            .map(|definition| ChatTool {
                kind: "function",
                function: ChatFunctionDefinition {
                    name: definition.name.clone(),
                    description: definition.description.clone(),
                    parameters: definition.parameters.clone(),
                },
            })
            .collect(),
        extra_body: Map::new(),
    }
}

impl ChatRequest {
    /// Asks the provider for stream usage only when `stream_usage` is on.
    pub(super) fn set_stream_usage(&mut self, stream_usage: bool) {
        self.stream_options = stream_usage.then_some(ChatStreamOptions {
            include_usage: true,
        });
    }
}
