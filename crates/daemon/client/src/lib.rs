//! The one contract the Daemon and every Client share: the Protocol's messages and the Client's
//! side of the socket. It also holds the rules a Client uses to follow a Session (`Follow`).
//! Among Miso crates it depends only on `miso-core`.

mod client;
mod follow;
mod protocol;
mod restore;
#[cfg(any(test, feature = "test-support"))]
mod test_support;
mod window;

pub use client::hello::{Standing, Started, StopOutcome, Target};
pub use client::reopen::{Patience, Reopening, reopen};
pub use client::{
    Client, ConnectError, DetachedDaemon, Inbound, Launcher, Receiving, SOCKET_FILE, Seated,
    Sending, hello_if_running, shutdown_daemon, start_daemon, stop_daemon,
};
pub use follow::{
    Answer, Answered, Assembling, Assembly, Follow, Gap, Paged, Pages, PromptCalls, REASON_GRACE,
    Replicas, RootLoop, Subagent, UserKey, Waiting, Work, busy_session, running,
};
pub use protocol::{
    AttachParams, Catalogs, ClientCall, ClientMessage, Fault, FilesParams, FindParams, GitParams,
    HelloParams, HelloResult, Incoming, ListedState, ListedSubagent, MAX_LINE_BYTES,
    MAX_TITLE_CHARS, OpenParams, OpenStart, Opened, Reader, ReloadParams, ReplyTurn, RequestParams,
    RpcError, SandboxBackend, SandboxStatus, SelfUpdateParams, SelfUpdateStatus, SendError,
    ServerError, ServerMessage, ServerResult, SessionEntry, SessionsParams, ShutdownParams,
    Snapshot, TurnRange, TurnsParams, TurnsReply, Unfollowable, Update, Writer, progress,
};
pub use window::{Attached, OPENING_TURNS, Window};

pub use restore::{ShownSettings, goes_on_in};

#[cfg(any(test, feature = "test-support"))]
pub use protocol::test_build_id;
#[cfg(any(test, feature = "test-support"))]
pub use test_support::{feed_commit, load_subagents, turns_reply, without_turns};
