//! JSON-RPC errors: the standard parse and request errors, and the daemon's own.

use miso_core::protocol::RequestId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC reserves -32000 to -32099 for the server; every `ServerError` shares one code and
/// is told apart by its typed `data`.
const SERVER_ERROR: i64 = -32000;

/// What the daemon refuses with, per the design's request table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ServerError {
    /// The open error's message, so the Client can print the cause.
    #[error("{message}")]
    NotFound { message: String },
    #[error("{message}")]
    Corrupt { message: String },
    #[error("{message}")]
    Io { message: String },
    /// The Session has no turn of the ID a request names, as when it has been removed.
    #[error("{message}")]
    UnknownTurn { message: String },
    #[error("the Session is not live")]
    NotLive,
    /// A later request took this one's place, as a new `find` does.
    #[error("the request was cancelled")]
    Cancelled,
}

/// An error response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    /// The line was not JSON.
    #[error("parse error: {0}")]
    Parse(String),
    /// The line was JSON but not a JSON-RPC 2.0 message.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("method not found: {0}")]
    MethodNotFound(String),
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error(transparent)]
    Server(ServerError),
    /// A refusal this build does not know, from a newer peer: an unknown code, or a
    /// `ServerError` it cannot read.
    #[error("{message}")]
    Other { code: i64, message: String },
}

/// `RpcError` as JSON-RPC writes it.
#[derive(Serialize, Deserialize)]
struct WireError {
    code: i64,
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

impl Serialize for RpcError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (code, data) = match self {
            Self::Other { code, .. } => (*code, None),
            Self::Parse(_) => (PARSE_ERROR, None),
            Self::InvalidRequest(_) => (INVALID_REQUEST, None),
            Self::MethodNotFound(_) => (METHOD_NOT_FOUND, None),
            Self::InvalidParams(_) => (INVALID_PARAMS, None),
            Self::Server(error) => (
                SERVER_ERROR,
                Some(serde_json::to_value(error).map_err(serde::ser::Error::custom)?),
            ),
        };
        WireError {
            code,
            message: self.to_string(),
            data,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RpcError {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let WireError {
            code,
            message,
            data,
        } = WireError::deserialize(deserializer)?;
        // `Display` prefixes the message with the variant's label; keep what follows it.
        let detail = |label: &str| message.strip_prefix(label).unwrap_or(&message).to_owned();
        Ok(match code {
            PARSE_ERROR => Self::Parse(detail("parse error: ")),
            INVALID_REQUEST => Self::InvalidRequest(detail("invalid request: ")),
            METHOD_NOT_FOUND => Self::MethodNotFound(detail("method not found: ")),
            INVALID_PARAMS => Self::InvalidParams(detail("invalid params: ")),
            SERVER_ERROR => match data.map(serde_json::from_value) {
                Some(Ok(error)) => Self::Server(error),
                _ => Self::Other { code, message },
            },
            _ => Self::Other { code, message },
        })
    }
}

/// A line that could not become a message, with the request id it named when it named one: what
/// the server answers with, leaving the connection open.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{error}")]
pub struct Fault {
    pub id: Option<RequestId>,
    pub error: RpcError,
}

impl Fault {
    pub(super) fn new(id: Option<RequestId>, error: RpcError) -> Self {
        Self { id, error }
    }
}
