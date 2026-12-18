//! One output line of `claude`, parsed once into a typed [`Message`].
//!
//! A malformed line, or a known type with the wrong shape, is an error. An unknown message
//! type is kept as [`Unknown`] (type and subtype only: bodies can hold prompts or the account
//! email), and an unknown stream event, delta or content block is tolerated.

use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;

/// Never holds text from the line: serde's messages quote offending values, which can be prompts.
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("not JSON (line {line}, column {column})")]
    Json { line: usize, column: usize },
    #[error("wrong shape for message type `{kind}`")]
    Shape { kind: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// The reply to the caller's `initialize` request (a control response carrying the account).
    Initialized(Initialized),
    StreamEvent(StreamEvent),
    /// A finished assistant message; `error` is set when the API call failed.
    Assistant {
        error: Option<String>,
    },
    Result(TurnResult),
    ControlRequest(ControlRequest),
    /// Claude Code gave up on a control request. `ClaudeProcess::next` never returns it.
    ControlCancel {
        request_id: String,
    },
    ControlResponse(ControlResponse),
    Unknown(Unknown),
}

impl Message {
    pub fn parse(line: &str) -> Result<Self, ParseError> {
        let value: Value = serde_json::from_str(line).map_err(|error| ParseError::Json {
            line: error.line(),
            column: error.column(),
        })?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let shape = |_: serde_json::Error| ParseError::Shape { kind: kind.clone() };
        match kind.as_str() {
            "" => Err(shape(serde_json::Error::custom("missing `type`"))),
            "stream_event" => {
                let raw = RawStreamEvent::deserialize(value).map_err(shape)?;
                Ok(Self::StreamEvent(raw.event.into()))
            }
            "assistant" => {
                let raw = RawAssistant::deserialize(value).map_err(shape)?;
                Ok(Self::Assistant { error: raw.error })
            }
            "result" => {
                let raw = RawResult::deserialize(value).map_err(shape)?;
                Ok(Self::Result(raw.into()))
            }
            "control_request" => {
                let raw = RawControlRequest::deserialize(value).map_err(shape)?;
                let body = ControlBody::from_request(raw.request).map_err(shape)?;
                Ok(Self::ControlRequest(ControlRequest {
                    request_id: raw.request_id,
                    body,
                }))
            }
            "control_cancel_request" => {
                let raw = RawCancel::deserialize(value).map_err(shape)?;
                Ok(Self::ControlCancel {
                    request_id: raw.request_id,
                })
            }
            "control_response" => {
                let raw = RawControlResponse::deserialize(value).map_err(shape)?;
                raw.response.into_message().map_err(shape)
            }
            _ => {
                let subtype = value
                    .get("subtype")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Ok(Self::Unknown(Unknown { kind, subtype }))
            }
        }
    }
}

/// A message type this crate does not read. The body is dropped on purpose.
#[derive(Debug, Clone, PartialEq)]
pub struct Unknown {
    pub kind: String,
    pub subtype: Option<String>,
}

/// Whether `claude` can make model calls, from the account in the `initialize` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    /// A plan login, or an API key in the environment.
    LoggedIn,
    LoggedOut,
}

/// The `initialize` reply. It holds no account detail beyond [`Login`]: the email is dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct Initialized {
    pub login: Login,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlRequest {
    pub request_id: String,
    pub body: ControlBody,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlBody {
    /// A JSON-RPC message for an in-process MCP server, to be answered with the same request id.
    McpMessage { server_name: String, message: Value },
    /// Any other subtype: answer it with an error.
    Other,
}

/// A reply to one of the caller's control requests (other than `initialize`).
#[derive(Debug, Clone, PartialEq)]
pub struct ControlResponse {
    pub request_id: String,
    pub result: Result<(), String>,
}

/// Tokens of one model call, as reported in `message_start` and `message_delta`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub output_tokens: u64,
}

/// The end of a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnResult {
    Success {
        /// The user messages this turn answers, by the uuids they were sent under. `None` when the
        /// result lists none (a `claude` that does not, or a turn not started by user text).
        user_message_uuids: Option<Vec<String>>,
    },
    Failure {
        api_error_status: Option<u16>,
        /// The `result` text, or when that is empty the `errors` of Claude Code's own failures
        /// (such as a settings error), one per line.
        message: Option<String>,
    },
}

impl TurnResult {
    /// Whether this turn answers the user message sent under `uuid`. A result that lists none is
    /// taken to: ending a call there is safe, while waiting for a result that may never name it is not.
    /// Every `result` seen did list them (2.1.341, 2.1.352), also one for text written while a reply
    /// streamed: each such text gets a `result` of its own, which names only it. A failure ends the
    /// turn whatever it names.
    pub fn answers(&self, uuid: &str) -> bool {
        match self {
            Self::Success { user_message_uuids } => user_message_uuids
                .as_ref()
                .is_none_or(|uuids| uuids.iter().any(|seen| seen == uuid)),
            Self::Failure { .. } => true,
        }
    }
}

/// An API stream event; every block-level event carries the block's `index`.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    MessageStart {
        usage: Usage,
    },
    BlockStart {
        index: u32,
        block: BlockStart,
    },
    Delta {
        index: u32,
        delta: Delta,
    },
    BlockStop {
        index: u32,
    },
    MessageDelta {
        stop_reason: Option<String>,
        usage: Option<Usage>,
    },
    MessageStop,
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockStart {
    Text,
    Thinking,
    ToolUse {
        id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(rename = "input_json_delta")]
    InputJson { partial_json: String },
    /// Such as `signature_delta`.
    #[serde(other)]
    Other,
}

// The wire shapes below differ from the types above, so they are read separately.

#[derive(Deserialize)]
struct RawStreamEvent {
    event: RawEvent,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum RawEvent {
    MessageStart {
        message: RawStartedMessage,
    },
    ContentBlockStart {
        index: u32,
        content_block: BlockStart,
    },
    ContentBlockDelta {
        index: u32,
        delta: Delta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: RawMessageDelta,
        usage: Option<Usage>,
    },
    MessageStop,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct RawStartedMessage {
    #[serde(default)]
    usage: Usage,
}

#[derive(Deserialize)]
struct RawMessageDelta {
    #[serde(default)]
    stop_reason: Option<String>,
}

impl From<RawEvent> for StreamEvent {
    fn from(raw: RawEvent) -> Self {
        match raw {
            RawEvent::MessageStart { message } => Self::MessageStart {
                usage: message.usage,
            },
            RawEvent::ContentBlockStart {
                index,
                content_block,
            } => Self::BlockStart {
                index,
                block: content_block,
            },
            RawEvent::ContentBlockDelta { index, delta } => Self::Delta { index, delta },
            RawEvent::ContentBlockStop { index } => Self::BlockStop { index },
            RawEvent::MessageDelta { delta, usage } => Self::MessageDelta {
                stop_reason: delta.stop_reason,
                usage,
            },
            RawEvent::MessageStop => Self::MessageStop,
            RawEvent::Other => Self::Other,
        }
    }
}

#[derive(Deserialize)]
struct RawResult {
    is_error: bool,
    #[serde(default)]
    api_error_status: Option<u16>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    errors: Option<Vec<String>>,
    #[serde(default)]
    user_message_uuids: Option<Vec<String>>,
}

impl From<RawResult> for TurnResult {
    fn from(raw: RawResult) -> Self {
        if !raw.is_error {
            return Self::Success {
                user_message_uuids: raw.user_message_uuids,
            };
        }
        let message = raw
            .result
            .filter(|text| !text.is_empty())
            .or_else(|| raw.errors.map(|errors| errors.join("\n")))
            .filter(|text| !text.is_empty());
        Self::Failure {
            api_error_status: raw.api_error_status,
            message,
        }
    }
}

#[derive(Deserialize)]
struct RawAssistant {
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct RawControlRequest {
    request_id: String,
    request: Value,
}

#[derive(Deserialize)]
struct RawCancel {
    request_id: String,
}

#[derive(Deserialize)]
struct RawMcp {
    server_name: String,
    message: Value,
}

impl ControlBody {
    fn from_request(request: Value) -> Result<Self, serde_json::Error> {
        if request.get("subtype").and_then(Value::as_str) == Some("mcp_message") {
            let RawMcp {
                server_name,
                message,
            } = RawMcp::deserialize(request)?;
            return Ok(Self::McpMessage {
                server_name,
                message,
            });
        }
        Ok(Self::Other)
    }
}

#[derive(Deserialize)]
struct RawControlResponse {
    response: RawOutcome,
}

#[derive(Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
enum RawOutcome {
    Success {
        request_id: String,
        response: Option<Value>,
    },
    Error {
        request_id: String,
        error: Option<String>,
    },
}

impl RawOutcome {
    fn into_message(self) -> Result<Message, serde_json::Error> {
        match self {
            Self::Error { request_id, error } => Ok(Message::ControlResponse(ControlResponse {
                request_id,
                result: Err(error.unwrap_or_default()),
            })),
            Self::Success {
                request_id,
                response,
            } => match response {
                Some(body) if body.get("account").is_some() => {
                    let init = RawInitialize::deserialize(body)?;
                    Ok(Message::Initialized(Initialized {
                        login: init.account.into(),
                        version: init.claude_code_version,
                    }))
                }
                _ => Ok(Message::ControlResponse(ControlResponse {
                    request_id,
                    result: Ok(()),
                })),
            },
        }
    }
}

#[derive(Deserialize)]
struct RawInitialize {
    account: RawAccount,
    #[serde(default)]
    claude_code_version: Option<String>,
}

// Fields are named so that the email is never read.
#[derive(Deserialize)]
struct RawAccount {
    #[serde(default, rename = "tokenSource")]
    token_source: Option<String>,
    #[serde(default, rename = "apiKeySource")]
    api_key_source: Option<String>,
}

impl From<RawAccount> for Login {
    fn from(account: RawAccount) -> Self {
        match (account.token_source.as_deref(), account.api_key_source) {
            (Some("none"), None) => Self::LoggedOut,
            _ => Self::LoggedIn,
        }
    }
}

#[cfg(test)]
mod tests;
