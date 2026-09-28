use super::ResponsesBackendPolicy;
use super::errors::error_body_preview;
use crate::provider::types::{ProviderError, ProviderEvent, ProviderReasoningItem, StopReason};
use serde::Deserialize;
use serde_json::Value;

pub(crate) const MAX_SSE_BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(crate) struct SseDecoder {
    buffer: Vec<u8>,
}

impl SseDecoder {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseMessage>, ProviderError> {
        if self.buffer.len().saturating_add(chunk.len()) > MAX_SSE_BUFFER_BYTES {
            return Err(ProviderError::Parse(format!(
                "OpenAI Responses SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
            )));
        }

        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();

        while let Some((idx, delimiter_len)) = find_frame_boundary(&self.buffer) {
            let frame = self.buffer.drain(..idx).collect::<Vec<u8>>();
            self.buffer.drain(..delimiter_len);
            let frame = std::str::from_utf8(&frame).map_err(|err| {
                ProviderError::Parse(format!("invalid OpenAI Responses SSE frame: {err}"))
            })?;
            if let Some(message) = parse_sse_message(frame) {
                messages.push(message);
            }
        }

        Ok(messages)
    }

    pub(crate) fn has_buffered_data(&self) -> bool {
        !self.buffer.is_empty()
    }
}

fn find_frame_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut idx = 0;
    while idx < buffer.len() {
        match buffer[idx] {
            b'\n' if buffer.get(idx + 1) == Some(&b'\n') => return Some((idx, 2)),
            b'\r' if buffer.get(idx + 1) == Some(&b'\r') => return Some((idx, 2)),
            b'\r'
                if buffer.get(idx + 1) == Some(&b'\n')
                    && buffer.get(idx + 2) == Some(&b'\r')
                    && buffer.get(idx + 3) == Some(&b'\n') =>
            {
                return Some((idx, 4));
            }
            _ => idx += 1,
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseMessage {
    pub(crate) event: Option<String>,
    pub(crate) data: String,
}

pub(crate) fn parse_sse_message(frame: &str) -> Option<SseMessage> {
    let mut event = None;
    let mut data_lines = Vec::new();

    for line in frame.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event = Some(value.trim_start().to_string());
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            data_lines.push(value.trim_start().to_string());
        }
    }

    if data_lines.is_empty() {
        return None;
    }

    Some(SseMessage {
        event,
        data: data_lines.join("\n"),
    })
}

/// A single Responses stream event, discriminated by the `type` field every
/// message carries. This replaces manually chasing `Value::get`/
/// `Value::pointer` chains keyed by a string re-matched at every call site
/// with one serde pass into optional, named fields; a field that's actually
/// required for a given event (e.g. `delta` on `response.reasoning.delta`)
/// is still enforced explicitly below via `required_field`/
/// `required_non_empty_field`, so the "missing X"/"empty X" errors callers
/// depend on are unchanged.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ResponseStreamEvent {
    #[serde(rename = "response.output_text.delta")]
    OutputTextDelta { delta: Option<String> },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    ReasoningSummaryTextDelta {
        item_id: Option<String>,
        output_index: Option<u64>,
        summary_index: Option<u64>,
        delta: Option<String>,
    },
    #[serde(rename = "response.reasoning.delta")]
    ReasoningDelta {
        item_id: Option<String>,
        delta: Option<String>,
    },
    #[serde(rename = "response.reasoning_summary_text.done")]
    ReasoningSummaryTextDone {
        item_id: Option<String>,
        output_index: Option<u64>,
        summary_index: Option<u64>,
        text: Option<String>,
        delta: Option<String>,
    },
    #[serde(rename = "response.output_item.added")]
    OutputItemAdded { item: Option<Value> },
    #[serde(rename = "response.output_item.done")]
    OutputItemDone { item: Option<Value> },
    #[serde(rename = "response.function_call_arguments.delta")]
    FunctionCallArgumentsDelta {
        item_id: Option<String>,
        delta: Option<String>,
    },
    #[serde(rename = "response.function_call_arguments.done")]
    FunctionCallArgumentsDone {
        item_id: Option<String>,
        arguments: Option<String>,
    },
    #[serde(rename = "response.content_part.delta")]
    ContentPartDelta {
        // The wire shape of `delta` here is genuinely polymorphic across
        // backends (a bare string, or `{"text": ...}`), so it's kept as a
        // `Value` and picked apart by `extract_content_part_delta` rather
        // than forced into one Rust shape.
        #[serde(default)]
        delta: Value,
        #[serde(default)]
        part: Value,
    },
    #[serde(rename = "response.completed")]
    Completed {},
    // `response.done`/`response.failed`/`response.incomplete` share the same
    // outcome shape (status/error/incomplete_details, sometimes nested under
    // a `response` object, sometimes flat) - see `ResponseOutcomePayload`.
    #[serde(rename = "response.done")]
    Done(ResponseOutcomePayload),
    #[serde(rename = "response.failed")]
    Failed(ResponseOutcomePayload),
    #[serde(rename = "response.incomplete")]
    Incomplete(ResponseOutcomePayload),
    /// Any event type this client doesn't act on.
    #[serde(other)]
    Unknown,
}

/// The outcome payload shared by `response.done`, `response.failed` and
/// `response.incomplete`. Some backends nest it under a `response` object
/// (matching the non-streaming Responses API shape); others put it at the
/// top level of the event itself. Both are accepted, nested taking priority,
/// matching the `/response/x` `.or_else` `/x` pointer fallbacks this
/// replaces - previously duplicated once for the top-level `"response.failed"`/
/// `"response.incomplete"` event kinds and again inside the `"response.done"`
/// handler.
#[derive(Debug, Deserialize, Default)]
struct ResponseOutcomePayload {
    #[serde(default)]
    response: Option<ResponseEnvelope>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    error: Option<ResponseErrorDetails>,
    #[serde(default)]
    incomplete_details: Option<ResponseIncompleteDetails>,
}

#[derive(Debug, Deserialize, Default)]
struct ResponseEnvelope {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    error: Option<ResponseErrorDetails>,
    #[serde(default)]
    incomplete_details: Option<ResponseIncompleteDetails>,
}

#[derive(Debug, Deserialize, Default)]
struct ResponseErrorDetails {
    message: Option<String>,
    code: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ResponseIncompleteDetails {
    reason: Option<String>,
}

impl ResponseOutcomePayload {
    fn status(&self) -> Option<&str> {
        self.response
            .as_ref()
            .and_then(|response| response.status.as_deref())
            .or(self.status.as_deref())
    }

    fn error(&self) -> Option<&ResponseErrorDetails> {
        self.response
            .as_ref()
            .and_then(|response| response.error.as_ref())
            .or(self.error.as_ref())
    }

    fn incomplete_reason(&self) -> Option<&str> {
        self.response
            .as_ref()
            .and_then(|response| response.incomplete_details.as_ref())
            .and_then(|details| details.reason.as_deref())
            .or_else(|| {
                self.incomplete_details
                    .as_ref()
                    .and_then(|details| details.reason.as_deref())
            })
    }
}

fn provider_event_for_failure(payload: &ResponseOutcomePayload) -> ProviderEvent {
    let error = payload.error();
    let message = error
        .and_then(|error| error.message.as_deref())
        .unwrap_or("Responses request failed")
        .to_string();
    let error_code = error.and_then(|error| error.code.clone());

    ProviderEvent::Error(ProviderError::Api {
        message,
        status_code: None,
        error_code,
    })
}

fn provider_event_for_incomplete(
    provider_label: &str,
    payload: &ResponseOutcomePayload,
) -> ProviderEvent {
    let reason = payload.incomplete_reason().unwrap_or("unknown");
    match reason {
        "max_output_tokens" | "max_tokens" => ProviderEvent::Done {
            stop_reason: StopReason::Length,
        },
        _ => ProviderEvent::Error(ProviderError::Api {
            message: format!("{provider_label} Responses request incomplete: {reason}"),
            status_code: None,
            error_code: None,
        }),
    }
}

pub(crate) fn parse_response_event(
    provider_label: &str,
    data: &str,
) -> Result<Option<ProviderEvent>, ProviderError> {
    let event: ResponseStreamEvent = serde_json::from_str(data).map_err(|err| {
        ProviderError::Parse(format!("invalid {provider_label} Responses event: {err}"))
    })?;

    match event {
        ResponseStreamEvent::OutputTextDelta { delta } => Ok(delta.map(ProviderEvent::TextDelta)),
        ResponseStreamEvent::ReasoningSummaryTextDelta {
            item_id,
            output_index,
            summary_index,
            delta,
        } => Ok(delta.map(|delta| {
            reasoning_summary_delta_event(item_id.as_deref(), output_index, summary_index, &delta)
        })),
        ResponseStreamEvent::ReasoningDelta { item_id, delta } => {
            Ok(Some(ProviderEvent::ReasoningTextDelta {
                provider_id: item_id,
                delta: required_field(provider_label, "delta", delta)?,
            }))
        }
        ResponseStreamEvent::ReasoningSummaryTextDone {
            item_id,
            output_index,
            summary_index,
            text,
            delta,
        } => Ok(text.or(delta).map(|text| {
            reasoning_summary_delta_event(item_id.as_deref(), output_index, summary_index, &text)
        })),
        ResponseStreamEvent::OutputItemAdded { item } => {
            let item = item.ok_or_else(|| {
                ProviderError::Parse(format!("{provider_label} Responses event missing item"))
            })?;
            parse_output_item_added(provider_label, &item)
        }
        ResponseStreamEvent::OutputItemDone { item } => match item {
            Some(item) => parse_output_item_done(provider_label, &item),
            None => Ok(None),
        },
        ResponseStreamEvent::FunctionCallArgumentsDelta { item_id, delta } => {
            Ok(Some(ProviderEvent::ToolCallArgumentsDelta {
                item_id: required_non_empty_field(provider_label, "item_id", item_id)?,
                delta: required_field(provider_label, "delta", delta)?,
            }))
        }
        ResponseStreamEvent::FunctionCallArgumentsDone { item_id, arguments } => {
            Ok(Some(ProviderEvent::ToolCallArgumentsDone {
                item_id: required_non_empty_field(provider_label, "item_id", item_id)?,
                arguments: required_field(provider_label, "arguments", arguments)?,
            }))
        }
        ResponseStreamEvent::ContentPartDelta { delta, part } => {
            Ok(extract_content_part_delta(&delta, &part)
                .map(|delta| ProviderEvent::TextDelta(delta.to_string())))
        }
        ResponseStreamEvent::Completed {} => Ok(Some(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })),
        ResponseStreamEvent::Done(payload) => {
            Ok(Some(match payload.status().unwrap_or("completed") {
                "completed" => ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
                "incomplete" => provider_event_for_incomplete(provider_label, &payload),
                "failed" => provider_event_for_failure(&payload),
                _ => return Ok(None),
            }))
        }
        ResponseStreamEvent::Failed(payload) => Ok(Some(provider_event_for_failure(&payload))),
        ResponseStreamEvent::Incomplete(payload) => Ok(Some(provider_event_for_incomplete(
            provider_label,
            &payload,
        ))),
        ResponseStreamEvent::Unknown => Ok(None),
    }
}

fn reasoning_summary_delta_event(
    item_id: Option<&str>,
    output_index: Option<u64>,
    summary_index: Option<u64>,
    delta: &str,
) -> ProviderEvent {
    let text_preview = error_body_preview(delta).unwrap_or_default();

    tracing::trace!(
        item_id = item_id.unwrap_or(""),
        output_index = output_index,
        summary_index = summary_index,
        text_preview = text_preview,
        "parsed Responses reasoning summary text"
    );

    ProviderEvent::ReasoningSummaryDelta {
        provider_id: item_id.map(str::to_string),
        delta: delta.to_string(),
    }
}

fn required_field(
    provider_label: &str,
    field: &str,
    value: Option<String>,
) -> Result<String, ProviderError> {
    value.ok_or_else(|| {
        ProviderError::Parse(format!("{provider_label} Responses event missing {field}"))
    })
}

fn required_non_empty_field(
    provider_label: &str,
    field: &str,
    value: Option<String>,
) -> Result<String, ProviderError> {
    let value = required_field(provider_label, field, value)?;
    (!value.is_empty()).then_some(value).ok_or_else(|| {
        ProviderError::Parse(format!(
            "{provider_label} Responses event has empty {field}"
        ))
    })
}

fn parse_output_item_added(
    provider_label: &str,
    item: &Value,
) -> Result<Option<ProviderEvent>, ProviderError> {
    match item.get("type").and_then(Value::as_str) {
        Some("reasoning") => Ok(Some(ProviderEvent::ReasoningStarted {
            provider_id: item.get("id").and_then(Value::as_str).map(str::to_string),
        })),
        Some("function_call") => Ok(Some(ProviderEvent::ToolCallStarted {
            item_id: required_non_empty_string(provider_label, item, "id")?,
            call_id: required_non_empty_string(provider_label, item, "call_id")?,
            name: required_string(provider_label, item, "name")?,
        })),
        _ => Ok(None),
    }
}

fn required_string(
    provider_label: &str,
    payload: &Value,
    field: &str,
) -> Result<String, ProviderError> {
    payload
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            ProviderError::Parse(format!("{provider_label} Responses event missing {field}"))
        })
}

fn required_non_empty_string(
    provider_label: &str,
    payload: &Value,
    field: &str,
) -> Result<String, ProviderError> {
    required_string(provider_label, payload, field).and_then(|value| {
        (!value.is_empty()).then_some(value).ok_or_else(|| {
            ProviderError::Parse(format!(
                "{provider_label} Responses event has empty {field}"
            ))
        })
    })
}

fn parse_output_item_done(
    provider_label: &str,
    item: &Value,
) -> Result<Option<ProviderEvent>, ProviderError> {
    match item.get("type").and_then(Value::as_str) {
        Some("reasoning") => Ok(Some(ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: item.get("id").and_then(Value::as_str).map(str::to_string),
            summaries: item
                .get("summary")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    entry
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect(),
            content: item
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    entry
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect(),
            encrypted_content: item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .map(str::to_string),
        }))),
        Some("function_call") => Ok(Some(ProviderEvent::ToolCallArgumentsDone {
            item_id: required_non_empty_string(provider_label, item, "id")?,
            arguments: required_string(provider_label, item, "arguments")?,
        })),
        _ => Ok(None),
    }
}

fn extract_content_part_delta<'a>(delta: &'a Value, part: &'a Value) -> Option<&'a str> {
    delta
        .pointer("/text")
        .and_then(Value::as_str)
        .or_else(|| part.pointer("/text").and_then(Value::as_str))
        .or_else(|| delta.as_str())
}

pub(crate) fn stream_end_error(
    policy: ResponsesBackendPolicy,
    decoder: &SseDecoder,
) -> ProviderError {
    if decoder.has_buffered_data() {
        ProviderError::Parse(format!(
            "{} Responses stream ended with incomplete SSE frame",
            policy.provider_label
        ))
    } else {
        ProviderError::Network {
            message: format!(
                "{} Responses stream ended before terminal event",
                policy.provider_label
            ),
            retryable: false,
        }
    }
}

pub(crate) fn process_sse_messages(
    decoder: &mut SseDecoder,
    chunk: &[u8],
    policy: ResponsesBackendPolicy,
) -> Result<Vec<ProviderEvent>, ProviderError> {
    let mut events = Vec::new();
    for message in decoder.push(chunk)? {
        if message.data == "[DONE]" {
            if !events.iter().any(|event| {
                matches!(event, ProviderEvent::Done { .. })
                    || matches!(event, ProviderEvent::Error(_))
            }) {
                events.push(ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                });
            }
            continue;
        }

        match parse_response_event(policy.provider_label, &message.data) {
            Ok(Some(event)) => {
                if matches!(event, ProviderEvent::Error(_)) {
                    events.push(event);
                    return Ok(events);
                }
                events.push(event);
            }
            Ok(None) => {
                tracing::trace!(
                    provider = policy.provider_label,
                    backend = policy.backend_label,
                    event_type = message.event.as_deref().unwrap_or("message"),
                    body_preview = error_body_preview(&message.data).unwrap_or_default(),
                    "ignoring Responses event"
                );
            }
            Err(err) => {
                tracing::warn!(
                    provider = policy.provider_label,
                    backend = policy.backend_label,
                    event_type = message.event.as_deref().unwrap_or("message"),
                    error = %err,
                    "failed to parse Responses event"
                );
                if !events.is_empty() {
                    events.push(ProviderEvent::Error(err.clone()));
                    return Ok(events);
                }
                return Err(err);
            }
        }
    }

    Ok(events)
}
