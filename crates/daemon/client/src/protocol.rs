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
//! line answers as refused. An error code or `ServerError` the Client does not know is still an
//! error answer, `RpcError::Other`, with the sender's message. The wire enums are externally
//! tagged and carry data, which `#[serde(other)]` cannot catch, so the envelope catches them:
//! `Incoming::parse` turns an unreadable line into a `Fault`.

mod codec;
mod encode;
mod error;
mod find;
mod message;
mod turns;

/// A build id for tests. The real one is the binary's (`main.rs`), so that no library code
/// depends on the git commit.
#[cfg(any(test, feature = "test-support"))]
pub(crate) const TEST_BUILD_ID: &str = concat!(env!("CARGO_PKG_VERSION"), "+test");

#[cfg(any(test, feature = "test-support"))]
pub fn test_build_id() -> semver::Version {
    TEST_BUILD_ID.parse().expect("the test build id is semver")
}

/// The oldest package version this build still talks to, as `hello` carries it. Raise it to the
/// next release's version when that release removes something a supported peer still needs
/// (US-4a), or ships a message or Session data that an older peer cannot read, or would ignore to
/// the user's harm. The committed version in `Cargo.toml` rises with it: a build below its own
/// minimum refuses its own Daemon (ADR-0006).
///
/// 0.2.0 does not talk to 0.1.0. `PlanDecision::{Approve, Revise, Refresh}` replace `BuildHere`,
/// `BuildFresh` and `Feedback`. 0.1.0 cannot read `ToolResult::InterruptedByRestart`, or open a
/// Session Log that records the Session's Mode or continuation, and it never shows the plan a
/// User Item was approved with. 0.1.0 cannot read a `Snapshot`, whose `children` became
/// `subagents`, and answers the `turns` request, which brings the turns an `attach` no longer
/// holds, with `method not found`. It also cannot read an ACP runtime binding, negotiated
/// capabilities, external activity Items and deltas, CLI-managed credential status or external
/// permission requests and their Session-addressed replies. An interrupted result submission can
/// also carry `ResultDeliveryState::Interrupted`.
pub(crate) const MIN_SUPPORTED: &str = "0.2.0";

pub use codec::{Incoming, MAX_LINE_BYTES, Reader, SendError, Writer};
pub use encode::{Unfollowable, progress};
pub use error::{Fault, RpcError, ServerError};
pub use find::FindParams;
pub use message::MAX_TITLE_CHARS;
pub use message::{
    AttachParams, Catalogs, ClientCall, ClientMessage, FilesParams, GitParams, HelloParams,
    HelloResult, ListedState, ListedSubagent, OpenParams, OpenStart, Opened, ReloadParams,
    RequestParams, SandboxBackend, SandboxStatus, SelfUpdateParams, SelfUpdateStatus,
    ServerMessage, ServerResult, SessionEntry, SessionsParams, ShutdownParams, Snapshot, Update,
};
pub use turns::{ReplyTurn, TurnRange, TurnsParams, TurnsReply};

#[cfg(test)]
mod tests;
