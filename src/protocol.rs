//! The Protocol between Clients and the Daemon: JSON-RPC 2.0, one message per line (ADR-0015).
//!
//! The messages are Miso's own (`Action`, `Reply`, `LogLine`, `LiveDelta`, `LiveChange`),
//! serialised. A socket line is parsed once, here, into a typed message or a `Fault`; nothing
//! past this module sees raw JSON. No IO beyond framing a byte stream: the server and the Client
//! own the sockets.
//!
//! The Protocol is a tolerant reader. A receiver ignores what it does not know (a field, a
//! variant, a method) and defaults what is missing (`#[serde(default)]` on a field added later). A
//! sender may add or remove fields, variants and methods. The one forbidden change is changing the
//! meaning or shape of an existing message: add a new name instead. A line a build cannot read is
//! never fatal: the Daemon answers an unknown method `RpcError::MethodNotFound` (and a variant it
//! does not know, `InvalidParams`), both naming the request, so a caller never waits. The Client
//! logs at warn and ignores a notification or result it cannot read, and settles the request that
//! line answers as refused. The wire enums are externally tagged and carry data, which
//! `#[serde(other)]` cannot catch, so the envelope catches them: `Incoming::parse` turns an
//! unreadable line into a `Fault`.

mod codec;
mod error;
mod message;

/// What `hello` carries as `version`: the package version, `+`, the git commit the build was
/// made from (`-dirty.<unix seconds the build script ran>` when it had local changes, so two
/// dirty builds of one commit differ; `unknown` outside a repository). Two builds of the same
/// version number differ here, so the Daemon of an older build is replaced (US-4).
pub const BUILD_ID: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("MISO_BUILD_COMMIT"));

pub use codec::{Incoming, MAX_LINE_BYTES, Reader, Writer};
pub use error::{Fault, RpcError, ServerError};
pub use message::{
    AttachParams, Catalogs, ChildSnapshot, ClientCall, ClientMessage, DetachParams, FilesParams,
    GitParams, HelloParams, HelloResult, OpenParams, OpenStart, Opened, RequestParams,
    ServerMessage, ServerResult, Snapshot, Update,
};

#[cfg(test)]
mod tests;
