//! The Protocol between Clients and the Daemon: JSON-RPC 2.0, one message per line (ADR-0015).
//!
//! The messages are Miso's own (`Action`, `Reply`, `LogLine`, `LiveDelta`, `LiveChange`),
//! serialised. A socket line is parsed once, here, into a typed message or a `Fault`; nothing
//! past this module sees raw JSON. No IO beyond framing a byte stream: the server and the Client
//! own the sockets.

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
