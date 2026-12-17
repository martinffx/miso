//! The two JSON-RPC errors the editor is told of, which every module here may need.

use agent_client_protocol::{Error, ErrorCode};

pub(super) fn invalid_params(message: String) -> Error {
    Error::new(ErrorCode::INVALID_PARAMS, message)
}

pub(super) fn internal(message: &str) -> Error {
    Error::new(ErrorCode::INTERNAL_ERROR, message)
}
