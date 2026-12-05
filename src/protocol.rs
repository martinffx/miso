//! The Protocol between Clients and the Daemon: JSON-RPC 2.0, one message per line (ADR-0015).
//!
//! The messages are Miso's own (`Action`, `Reply`, `LogLine`, `LiveDelta`, `LiveChange`),
//! serialised. A socket line is parsed once, here, into a typed message or a `Fault`; nothing
//! past this module sees raw JSON. No IO beyond framing a byte stream: the server and the Client
//! own the sockets.

mod codec;
mod error;
mod message;

pub use codec::{Incoming, MAX_LINE_BYTES, Reader, Writer};
pub use error::{Fault, RpcError, ServerError};
pub use message::{
    AttachParams, ChildSnapshot, ClientCall, ClientMessage, DetachParams, Events, FilesParams,
    GitParams, HelloParams, HelloResult, OpenParams, OpenStart, Opened, RequestParams,
    ServerMessage, ServerResult, Snapshot, Update,
};

#[cfg(test)]
mod tests;
