//! The one contract the Daemon and every Client share: the Protocol's messages and the Client's
//! side of the socket. It also holds the rules a Client uses to follow a Session (`Follow`).
//! Among Miso crates it depends only on `miso-core`.

mod client;
mod follow;
mod protocol;
#[cfg(any(test, feature = "test-support"))]
mod test_support;

pub use client::hello::{Standing, Target};
pub use client::{
    Client, ConnectError, DetachedDaemon, Inbound, Launcher, Receiving, SOCKET_FILE, Seated,
    Sending, shutdown_daemon,
};
pub use follow::{
    Answer, Attaching, Follow, Gap, Load, Loader, PromptCalls, REASON_GRACE, Replicas, RootLoop,
    Subagent, UserKey, Waiting, Work, busy_session, running,
};
pub use protocol::{
    AttachParams, Attached, Catalogs, ChildSnapshot, ClientCall, ClientMessage, Fault, FilesParams,
    GitParams, HelloParams, HelloResult, Incoming, ListedState, ListedSubagent, MAX_LINE_BYTES,
    MAX_TITLE_CHARS, OpenParams, OpenStart, Opened, Reader, ReloadParams, RequestParams, RpcError,
    SandboxBackend, SandboxStatus, SendError, ServerError, ServerMessage, ServerResult,
    SessionEntry, SessionsParams, ShutdownParams, Snapshot, SubagentParams, Unfollowable, Update,
    Writer, progress,
};

#[cfg(any(test, feature = "test-support"))]
pub use protocol::test_build_id;
#[cfg(any(test, feature = "test-support"))]
pub use test_support::feed_commit;
