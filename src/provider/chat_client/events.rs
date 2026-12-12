//! Decodes a Chat Completions `chat.completion.chunk` SSE stream into [`ProviderEvent`]s.
//!
//! Only `choices[0].delta.content`, `choices[0].delta.tool_calls[]`,
//! `choices[0].finish_reason` and a top-level `error` are read; everything else
//! (`reasoning_content`, `usage`, `role`, empty `choices`) is ignored.

use crate::provider::sse::{SseDecoder, SseMessage};
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct Chunk {
    error: Option<Value>,
    choices: Option<Vec<Choice>>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Delta {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCallFragment>>,
}

#[derive(Debug, Deserialize)]
struct ToolCallFragment {
    index: Option<u64>,
    id: Option<String>,
    function: Option<FunctionFragment>,
}

#[derive(Debug, Deserialize)]
struct FunctionFragment {
    name: Option<String>,
    arguments: Option<String>,
}

/// A tool call whose arguments are still streaming. `id` is both the item id and the call id.
struct OpenCall {
    index: Option<u64>,
    id: String,
    arguments: String,
}

enum StreamState {
    /// No terminal event yet; `calls` are the tool calls opened so far.
    Streaming { calls: Vec<OpenCall> },
    /// `Done` or `Error` has been emitted; nothing follows.
    Finished,
}

/// Turns SSE bytes into [`ProviderEvent`]s. Feed each body chunk to
/// [`push_bytes`](Self::push_bytes) and call [`finish`](Self::finish) when the body ends.
/// The last event of a stream is always `Done` or `Error`; once it is out the decoder is silent.
pub(crate) struct ChatStreamDecoder {
    sse: SseDecoder,
    state: StreamState,
}

impl Default for ChatStreamDecoder {
    fn default() -> Self {
        Self {
            sse: SseDecoder::default(),
            state: StreamState::Streaming { calls: Vec::new() },
        }
    }
}

impl ChatStreamDecoder {
    pub(crate) fn push_bytes(&mut self, chunk: &[u8]) -> Vec<ProviderEvent> {
        if matches!(self.state, StreamState::Finished) {
            return Vec::new();
        }
        match self.sse.push(chunk) {
            Ok(messages) => messages
                .into_iter()
                .flat_map(|message| self.push_message(message))
                .collect(),
            Err(err) => self.fail(err),
        }
    }

    fn push_message(&mut self, message: SseMessage) -> Vec<ProviderEvent> {
        let StreamState::Streaming { calls } = &mut self.state else {
            return Vec::new();
        };
        let outcome = if message.data == "[DONE]" {
            Outcome::Terminal(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }])
        } else {
            match serde_json::from_str::<Chunk>(&message.data) {
                Ok(chunk) => apply_chunk(calls, chunk),
                Err(err) => Outcome::Terminal(vec![ProviderEvent::Error(ProviderError::Parse(
                    format!("invalid Chat Completions chunk: {err}"),
                ))]),
            }
        };
        match outcome {
            Outcome::Continue(events) => events,
            Outcome::Terminal(events) => {
                self.state = StreamState::Finished;
                events
            }
        }
    }

    /// The body ended: an error unless a terminal event already went out.
    pub(crate) fn finish(&mut self) -> Option<ProviderEvent> {
        if matches!(self.state, StreamState::Finished) {
            return None;
        }
        self.state = StreamState::Finished;
        Some(ProviderEvent::Error(if self.sse.has_buffered_data() {
            ProviderError::Parse(
                "Chat Completions stream ended with incomplete SSE frame".to_string(),
            )
        } else {
            ProviderError::Network {
                message: "Chat Completions stream ended before terminal event".to_string(),
                retryable: false,
            }
        }))
    }

    fn fail(&mut self, err: ProviderError) -> Vec<ProviderEvent> {
        self.state = StreamState::Finished;
        vec![ProviderEvent::Error(err)]
    }
}

enum Outcome {
    Continue(Vec<ProviderEvent>),
    Terminal(Vec<ProviderEvent>),
}

fn apply_chunk(calls: &mut Vec<OpenCall>, chunk: Chunk) -> Outcome {
    if let Some(error) = chunk.error {
        return Outcome::Terminal(vec![ProviderEvent::Error(api_error(&error))]);
    }
    let Some(choice) = chunk.choices.and_then(|choices| choices.into_iter().next()) else {
        return Outcome::Continue(Vec::new());
    };

    let mut events = Vec::new();
    if let Some(delta) = choice.delta {
        if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
            events.push(ProviderEvent::TextDelta(text));
        }
        for fragment in delta.tool_calls.into_iter().flatten() {
            if let Err(err) = apply_fragment(calls, fragment, &mut events) {
                events.push(ProviderEvent::Error(err));
                return Outcome::Terminal(events);
            }
        }
    }

    let Some(reason) = choice.finish_reason.filter(|reason| !reason.is_empty()) else {
        return Outcome::Continue(events);
    };
    let stop_reason = match reason.as_str() {
        "stop" | "tool_calls" => StopReason::EndTurn,
        // Open calls are left to the Agent loop's incomplete-call handling.
        "length" => StopReason::Length,
        _ => StopReason::Other,
    };
    if stop_reason != StopReason::Length {
        events.extend(
            calls
                .drain(..)
                .map(|call| ProviderEvent::ToolCallArgumentsDone {
                    item_id: call.id,
                    arguments: if call.arguments.is_empty() {
                        "{}".to_string()
                    } else {
                        call.arguments
                    },
                }),
        );
    }
    events.push(ProviderEvent::Done { stop_reason });
    Outcome::Terminal(events)
}

fn apply_fragment(
    calls: &mut Vec<OpenCall>,
    fragment: ToolCallFragment,
    events: &mut Vec<ProviderEvent>,
) -> Result<(), ProviderError> {
    let ToolCallFragment {
        index,
        id,
        function,
    } = fragment;
    let (name, arguments) = function.map_or((None, None), |f| (f.name, f.arguments));

    let position = match resolve(calls, index, id.as_deref()) {
        Some(position) => position,
        None => {
            let (Some(id), Some(name)) = (id, name) else {
                return Err(ProviderError::Parse(format!(
                    "Chat Completions tool call {} started without an id and a name",
                    index.map_or_else(|| "(no index)".to_string(), |index| index.to_string())
                )));
            };
            events.push(ProviderEvent::ToolCallStarted {
                item_id: id.clone(),
                call_id: id.clone(),
                name,
            });
            calls.push(OpenCall {
                index,
                id,
                arguments: String::new(),
            });
            calls.len() - 1
        }
    };

    if let Some(delta) = arguments.filter(|delta| !delta.is_empty()) {
        let call = &mut calls[position];
        call.arguments.push_str(&delta);
        events.push(ProviderEvent::ToolCallArgumentsDelta {
            item_id: call.id.clone(),
            delta,
        });
    }
    Ok(())
}

/// The open call a fragment continues, or `None` when it opens a new one. An `index` names the
/// latest call opened at it unless the fragment carries a different `id`; without an `index` the
/// `id` names the call, and with neither the fragment continues the most recently opened call.
fn resolve(calls: &[OpenCall], index: Option<u64>, id: Option<&str>) -> Option<usize> {
    match (index, id) {
        (Some(index), id) => calls
            .iter()
            .rposition(|call| call.index == Some(index))
            .filter(|&position| id.is_none_or(|id| calls[position].id == id)),
        (None, Some(id)) => calls.iter().rposition(|call| call.id == id),
        (None, None) => calls.len().checked_sub(1),
    }
}

fn api_error(error: &Value) -> ProviderError {
    let message = match error {
        Value::String(message) => Some(message.as_str()),
        other => other.get("message").and_then(Value::as_str),
    };
    let error_code = error.get("code").and_then(|code| match code {
        Value::String(code) => Some(code.clone()),
        Value::Number(code) => Some(code.to_string()),
        _ => None,
    });
    ProviderError::Api {
        message: message
            .unwrap_or("Chat Completions request failed")
            .to_string(),
        status_code: None,
        error_code,
    }
}
