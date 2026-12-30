//! Decodes a Chat Completions `chat.completion.chunk` SSE stream into [`ProviderEvent`]s.
//!
//! Only `choices[0].delta.content`, `choices[0].delta.reasoning`,
//! `choices[0].delta.reasoning_content`, `choices[0].delta.tool_calls[]`,
//! `choices[0].finish_reason`, top-level `usage` and a top-level `error` are
//! read; everything else (`role`, empty `choices` without usage) is ignored.

use crate::chat_client::ReasoningField;
use crate::sse::{SseDecoder, SseMessage};
use miso_core::provider::types::{
    ProviderError, ProviderEvent, ProviderReasoningItem, ProviderUsage, StopReason, TokenCounts,
};
use serde::Deserialize;
use serde_json::Value;

// review-decision: Chat chunks deserialize strictly, unlike the lenient Responses decoder — no configured provider has been seen sending wrong-typed fields, and a Parse error names the problem. Reconsider if a configured provider streams loosely typed fields (e.g. content as an array).
#[derive(Debug, Deserialize)]
struct Chunk {
    error: Option<Value>,
    choices: Option<Vec<Choice>>,
    usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    prompt_tokens_details: Option<PromptTokensDetails>,
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    cached_tokens: Option<u64>,
}

impl Usage {
    /// `prompt_tokens` and `completion_tokens` are required; `cached_tokens` defaults to 0 and is
    /// capped at `prompt_tokens`. Chat Completions reports no billed cost.
    fn into_provider_usage(self) -> Option<ProviderUsage> {
        let input = self.prompt_tokens?;
        let output = self.completion_tokens?;
        let cached = self
            .prompt_tokens_details
            .and_then(|details| details.cached_tokens)
            .unwrap_or(0)
            .min(input);
        Some(ProviderUsage {
            tokens: TokenCounts {
                input,
                cached,
                output,
            },
            billed: None,
        })
    }
}

#[derive(Debug, Deserialize)]
struct Choice {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Delta {
    content: Option<String>,
    reasoning: Option<String>,
    reasoning_content: Option<String>,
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

/// The live streaming state. `calls` are the tool calls opened so far, `usage` is
/// the latest complete one, reported just before the terminal event since a provider may send a
/// running total with every chunk, `stop_reason` is the
/// `finish_reason` whose `Done` waits for `[DONE]` or the body's end so a following usage
/// chunk is still read, and `reasoning` is the text accumulated for the open reasoning item.
struct StreamingState {
    calls: Vec<OpenCall>,
    usage: Option<ProviderUsage>,
    stop_reason: Option<StopReason>,
    reasoning: Option<String>,
}

enum StreamState {
    /// No terminal event yet.
    Streaming(StreamingState),
    /// `Done` or `Error` has been emitted; nothing follows.
    Finished,
}

/// Turns SSE bytes into [`ProviderEvent`]s. Feed each body chunk to
/// [`push_bytes`](Self::push_bytes) and call [`finish`](Self::finish) when the body ends.
/// The last event of a stream is always `Done` or `Error`; once it is out the decoder is silent.
pub(crate) struct ChatStreamDecoder {
    sse: SseDecoder,
    state: StreamState,
    reasoning_field: Option<ReasoningField>,
}

impl ChatStreamDecoder {
    /// A decoder that reads reasoning from `reasoning_field`, or from `reasoning` and
    /// `reasoning_content` when it is unset.
    pub(crate) fn new(reasoning_field: Option<ReasoningField>) -> Self {
        Self {
            sse: SseDecoder::default(),
            state: StreamState::Streaming(StreamingState {
                calls: Vec::new(),
                usage: None,
                stop_reason: None,
                reasoning: None,
            }),
            reasoning_field,
        }
    }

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
        let reasoning_field = self.reasoning_field;
        let StreamState::Streaming(state) = &mut self.state else {
            return Vec::new();
        };
        let outcome = if message.data == "[DONE]" {
            let mut events = Vec::new();
            complete_reasoning(&mut state.reasoning, &mut events);
            events.push(ProviderEvent::Done {
                stop_reason: state.stop_reason.take().unwrap_or(StopReason::EndTurn),
            });
            Outcome::Terminal(events)
        } else {
            match serde_json::from_str::<Chunk>(&message.data) {
                Ok(chunk) => apply_chunk(state, chunk, reasoning_field),
                Err(err) => Outcome::Terminal(vec![ProviderEvent::Error(ProviderError::Parse(
                    format!("invalid Chat Completions chunk: {err}"),
                ))]),
            }
        };
        match outcome {
            Outcome::Continue(events) => events,
            Outcome::Terminal(events) => self.end(events),
        }
    }

    /// The body ended: `Done` when a `finish_reason` was seen, else an error.
    pub(crate) fn finish(&mut self) -> Vec<ProviderEvent> {
        let StreamState::Streaming(state) = &mut self.state else {
            return Vec::new();
        };
        let event = match state.stop_reason.take() {
            Some(stop_reason) => ProviderEvent::Done { stop_reason },
            None if self.sse.has_buffered_data() => ProviderEvent::Error(ProviderError::Parse(
                "Chat Completions stream ended with incomplete SSE frame".to_string(),
            )),
            None => ProviderEvent::Error(ProviderError::Network {
                message: "Chat Completions stream ended before terminal event".to_string(),
                retryable: false,
            }),
        };
        self.end(vec![event])
    }

    /// The stream failed outside what it said.
    pub(crate) fn fail(&mut self, err: ProviderError) -> Vec<ProviderEvent> {
        self.end(vec![ProviderEvent::Error(err)])
    }

    /// Ends the stream with `events`, whose last is terminal, and the usage just before that one.
    fn end(&mut self, mut events: Vec<ProviderEvent>) -> Vec<ProviderEvent> {
        if let StreamState::Streaming(StreamingState {
            usage: Some(usage), ..
        }) = std::mem::replace(&mut self.state, StreamState::Finished)
        {
            events.insert(events.len().saturating_sub(1), ProviderEvent::Usage(usage));
        }
        events
    }
}

enum Outcome {
    Continue(Vec<ProviderEvent>),
    Terminal(Vec<ProviderEvent>),
}

fn apply_chunk(
    state: &mut StreamingState,
    chunk: Chunk,
    reasoning_field: Option<ReasoningField>,
) -> Outcome {
    let StreamingState {
        calls,
        usage: latest_usage,
        stop_reason,
        reasoning,
    } = state;
    let Chunk {
        error,
        choices,
        usage,
    } = chunk;
    if let Some(usage) = usage.and_then(Usage::into_provider_usage) {
        *latest_usage = Some(usage);
    }
    if let Some(error) = error {
        return Outcome::Terminal(vec![ProviderEvent::Error(api_error(&error))]);
    }

    let mut events = Vec::new();
    if stop_reason.is_none()
        && let Some(choice) = choices.and_then(|choices| choices.into_iter().next())
    {
        if let Some(delta) = choice.delta {
            let Delta {
                content,
                reasoning: reasoning_alt,
                reasoning_content,
                tool_calls,
            } = delta;
            let reasoning_text = match reasoning_field {
                Some(ReasoningField::Reasoning) => reasoning_alt,
                Some(ReasoningField::ReasoningContent) => reasoning_content,
                None => reasoning_alt
                    .filter(|text| !text.is_empty())
                    .or_else(|| reasoning_content.filter(|text| !text.is_empty())),
            }
            .filter(|text| !text.is_empty());
            if let Some(text) = reasoning_text {
                if reasoning.is_none() {
                    events.push(ProviderEvent::ReasoningStarted { provider_id: None });
                    *reasoning = Some(String::new());
                }
                if let Some(reasoning) = reasoning.as_mut() {
                    reasoning.push_str(&text);
                }
                events.push(ProviderEvent::ReasoningSummaryDelta {
                    provider_id: None,
                    delta: text,
                });
            }
            if let Some(text) = content.filter(|text| !text.is_empty()) {
                complete_reasoning(reasoning, &mut events);
                events.push(ProviderEvent::TextDelta(text));
            }
            for fragment in tool_calls.into_iter().flatten() {
                complete_reasoning(reasoning, &mut events);
                if let Err(err) = apply_fragment(calls, fragment, &mut events) {
                    events.push(ProviderEvent::Error(err));
                    return Outcome::Terminal(events);
                }
            }
        }

        if let Some(reason) = choice.finish_reason.filter(|reason| !reason.is_empty()) {
            complete_reasoning(reasoning, &mut events);
            let reason = match reason.as_str() {
                "stop" | "tool_calls" => StopReason::EndTurn,
                // Open calls are left to the Agent loop's incomplete-call handling.
                "length" => StopReason::Length,
                _ => StopReason::Other,
            };
            if reason != StopReason::Length {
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
            *stop_reason = Some(reason);
        }
    }
    Outcome::Continue(events)
}

/// Closes the open reasoning item, if any, with the text accumulated for it.
fn complete_reasoning(reasoning: &mut Option<String>, events: &mut Vec<ProviderEvent>) {
    if let Some(text) = reasoning.take() {
        events.push(ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: None,
            summaries: vec![text],
            content: Vec::new(),
            encrypted_content: None,
        }));
    }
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
        refusal: None,
    }
}
