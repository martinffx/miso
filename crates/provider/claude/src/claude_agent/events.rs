//! Turns the messages of one Provider Call into `ProviderEvent`s.
//!
//! A call ends at `message_stop` when the message called Miso's tools (Claude Code serves them inside
//! the crate and carries on in a new message, which is the next call) and otherwise at the turn
//! `result`. A `result` that does not answer the text the call sent is of an older turn that Claude
//! Code carried on with by itself, so the call goes on to the result of its own. Nothing is emitted
//! after the end. A mapper serves one call, so the provider makes a fresh one for each call on the
//! same process.

use super::MCP_SERVER;
use claude_agent::{
    BlockStart, Delta, Error, Message, StreamEvent, TurnResult, Usage, tool_prefix,
};
use miso_core::provider::types::{
    ProviderError, ProviderEvent, ProviderReasoningItem, ProviderUsage, StopReason, TokenCounts,
};
use std::collections::BTreeMap;

const LOGIN_HINT: &str = "run `claude auth login`";

/// One content block, by the `index` it streams under.
enum Block {
    Text,
    Thinking(String),
    ToolUse { id: String, arguments: String },
}

/// A model message being streamed.
#[derive(Default)]
struct Open {
    blocks: BTreeMap<u32, Block>,
    /// From `message_start`, replaced by the final counts of `message_delta`.
    usage: Usage,
    /// Whether a `message_delta` came: a message without one reports no usage.
    counted: bool,
    tool_calls: bool,
}

#[derive(Default)]
enum Phase {
    /// No message is open: none has come yet, or the last ended without a call to Miso's tools.
    #[default]
    Closed,
    Open(Open),
    Finished,
}

pub(super) struct EventMapper {
    phase: Phase,
    /// The `error` of an `assistant` message, which comes before the failing result.
    error_kind: Option<String>,
    /// Why the latest message stopped.
    stop: StopReason,
    /// The uuid of the last user text this call wrote, if it wrote any.
    sent: Option<String>,
}

impl Default for EventMapper {
    fn default() -> Self {
        Self {
            phase: Phase::default(),
            error_kind: None,
            stop: StopReason::EndTurn,
            sent: None,
        }
    }
}

impl EventMapper {
    /// A call that wrote the user message `uuid`: its turn ends at the `result` that answers it.
    pub(super) fn answering(uuid: Option<String>) -> Self {
        Self {
            sent: uuid,
            ..Self::default()
        }
    }

    pub(super) fn is_finished(&self) -> bool {
        matches!(self.phase, Phase::Finished)
    }

    pub(super) fn on_message(&mut self, message: Message) -> Vec<ProviderEvent> {
        if self.is_finished() {
            return Vec::new();
        }
        match message {
            Message::StreamEvent(event) => self.on_stream(event),
            Message::Assistant { error } => {
                self.error_kind = error.or(self.error_kind.take());
                Vec::new()
            }
            Message::Result(result) => self.on_result(&result),
            _ => Vec::new(),
        }
    }

    /// The process failed or ended; the call ends with an error unless it already ended.
    pub(super) fn on_error(&mut self, error: &Error) -> Vec<ProviderEvent> {
        if self.is_finished() {
            return Vec::new();
        }
        self.finish(ProviderEvent::Error(provider_error(error)))
    }

    fn on_stream(&mut self, event: StreamEvent) -> Vec<ProviderEvent> {
        if let StreamEvent::MessageStart { usage } = event {
            self.phase = Phase::Open(Open {
                usage,
                ..Open::default()
            });
            return Vec::new();
        }
        let Phase::Open(open) = &mut self.phase else {
            return Vec::new();
        };
        match event {
            StreamEvent::BlockStart { index, block } => open.start(index, block),
            StreamEvent::Delta { index, delta } => open.delta(index, delta),
            StreamEvent::BlockStop { index } => open.stop(index),
            StreamEvent::MessageDelta { stop_reason, usage } => {
                self.stop = match stop_reason.as_deref() {
                    Some("max_tokens") => StopReason::Length,
                    Some("end_turn" | "tool_use" | "stop_sequence") | None => StopReason::EndTurn,
                    Some(_) => StopReason::Other,
                };
                open.usage = usage.unwrap_or(open.usage);
                open.counted = true;
                Vec::new()
            }
            // Usage is reported once per message, with its latest counts. A message cut off
            // before this reports none, as the Responses client does for a mid-stream error.
            StreamEvent::MessageStop if open.tool_calls => {
                let mut events = open.usage_events();
                events.extend(self.finish(ProviderEvent::Done {
                    stop_reason: self.stop,
                }));
                events
            }
            StreamEvent::MessageStop => {
                let events = open.usage_events();
                self.phase = Phase::Closed;
                events
            }
            StreamEvent::MessageStart { .. } | StreamEvent::Other => Vec::new(),
        }
    }

    fn on_result(&mut self, result: &TurnResult) -> Vec<ProviderEvent> {
        match result {
            TurnResult::Failure {
                api_error_status,
                message,
            } => {
                let error = result_error(
                    self.error_kind.as_deref(),
                    *api_error_status,
                    message.as_deref(),
                );
                self.finish(ProviderEvent::Error(error))
            }
            // Not for the text this call sent: Claude Code carried on a turn of its own, and the
            // reply to the text is still to come.
            TurnResult::Success { .. }
                if self
                    .sent
                    .as_deref()
                    .is_some_and(|uuid| !result.answers(uuid)) =>
            {
                self.phase = Phase::Closed;
                Vec::new()
            }
            TurnResult::Success { .. } => self.finish(ProviderEvent::Done {
                stop_reason: self.stop,
            }),
        }
    }

    fn finish(&mut self, last: ProviderEvent) -> Vec<ProviderEvent> {
        self.phase = Phase::Finished;
        vec![last]
    }
}

impl Open {
    fn usage_events(&self) -> Vec<ProviderEvent> {
        self.counted
            .then(|| usage_event(self.usage))
            .into_iter()
            .collect()
    }

    fn start(&mut self, index: u32, block: BlockStart) -> Vec<ProviderEvent> {
        match block {
            BlockStart::Text => {
                self.blocks.insert(index, Block::Text);
                Vec::new()
            }
            BlockStart::Thinking => {
                self.blocks.insert(index, Block::Thinking(String::new()));
                vec![ProviderEvent::ReasoningStarted { provider_id: None }]
            }
            BlockStart::ToolUse { id, name } => {
                // Claude Code refuses a bare name itself and Claude calls again, so it is not Miso's.
                let Some(name) = name.strip_prefix(&tool_prefix(MCP_SERVER)) else {
                    return Vec::new();
                };
                self.tool_calls = true;
                let started = ProviderEvent::ToolCallStarted {
                    item_id: id.clone(),
                    call_id: id.clone(),
                    name: name.to_owned(),
                };
                self.blocks.insert(
                    index,
                    Block::ToolUse {
                        id,
                        arguments: String::new(),
                    },
                );
                vec![started]
            }
            BlockStart::Other => Vec::new(),
        }
    }

    fn delta(&mut self, index: u32, delta: Delta) -> Vec<ProviderEvent> {
        match (self.blocks.get_mut(&index), delta) {
            (Some(Block::Text), Delta::Text { text }) if !text.is_empty() => {
                vec![ProviderEvent::TextDelta(text)]
            }
            (Some(Block::Thinking(summary)), Delta::Thinking { thinking }) => {
                summary.push_str(&thinking);
                vec![ProviderEvent::ReasoningSummaryDelta {
                    provider_id: None,
                    delta: thinking,
                }]
            }
            (Some(Block::ToolUse { id, arguments }), Delta::InputJson { partial_json })
                if !partial_json.is_empty() =>
            {
                arguments.push_str(&partial_json);
                vec![ProviderEvent::ToolCallArgumentsDelta {
                    item_id: id.clone(),
                    delta: partial_json,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, index: u32) -> Vec<ProviderEvent> {
        match self.blocks.remove(&index) {
            Some(Block::Thinking(summary)) => {
                vec![ProviderEvent::ReasoningDone(ProviderReasoningItem {
                    provider_id: None,
                    summaries: Some(summary)
                        .filter(|s| !s.is_empty())
                        .into_iter()
                        .collect(),
                    content: Vec::new(),
                    encrypted_content: None,
                })]
            }
            Some(Block::ToolUse { id, arguments }) => {
                vec![ProviderEvent::ToolCallArgumentsDone {
                    item_id: id,
                    // A call without input streams no JSON.
                    arguments: if arguments.is_empty() {
                        "{}".into()
                    } else {
                        arguments
                    },
                }]
            }
            Some(Block::Text) | None => Vec::new(),
        }
    }
}

/// `input` holds the cache reads and writes, `cached` the reads.
fn usage_event(usage: Usage) -> ProviderEvent {
    let input = usage
        .input_tokens
        .saturating_add(usage.cache_creation_input_tokens)
        .saturating_add(usage.cache_read_input_tokens);
    ProviderEvent::Usage(ProviderUsage {
        tokens: TokenCounts {
            input,
            cached: usage.cache_read_input_tokens,
            output: usage.output_tokens,
        },
        billed: None,
    })
}

/// An API failure, with Claude Code's own message.
fn result_error(
    kind: Option<&str>,
    api_error_status: Option<u16>,
    message: Option<&str>,
) -> ProviderError {
    let text = one_line(message.unwrap_or("Claude Code reported an error"));
    match kind {
        Some("authentication_failed") => {
            ProviderError::Credential(format!("{text} ({LOGIN_HINT})"))
        }
        _ => ProviderError::Api {
            message: text,
            status_code: api_error_status,
            error_code: kind.map(str::to_owned),
            refusal: None,
        },
    }
}

/// Shown in a one-row Activity Row, so one line: Claude Code's `errors` come joined by newlines.
fn one_line(text: &str) -> String {
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("; ")
}

/// The crate's errors show no prompt, argument or line, and no more than Claude Code's own
/// `errors` (a path or a parser message, never a prompt or the account), so their text is safe to
/// pass on.
pub(super) fn provider_error(error: &Error) -> ProviderError {
    let text = one_line(&error.to_string());
    match error {
        Error::ExecutableNotFound => {
            ProviderError::Configuration(format!("{text}; install Claude Code"))
        }
        Error::LoggedOut => ProviderError::Credential(format!("{text}; {LOGIN_HINT}")),
        Error::TooOld { .. } => {
            ProviderError::Configuration(format!("{text}; run `claude update`"))
        }
        Error::Parse(_) => ProviderError::Parse(text),
        Error::HandshakeTimeout
        | Error::Exited { .. }
        | Error::Closed
        | Error::Spawn(_)
        | Error::Rejected(_)
        | Error::CallCancelled(_) => ProviderError::Internal(text),
    }
}

#[cfg(test)]
mod tests;
