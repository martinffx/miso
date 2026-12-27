#[cfg(not(unix))]
compile_error!("miso supports Unix targets only");

pub mod acp;
pub mod agent;
pub mod app;
pub mod auth;
pub mod cli;
pub(crate) mod client {
    #[cfg(test)]
    pub(crate) use miso_client::Launcher;
    pub(crate) use miso_client::{
        Client, ConnectError, DetachedDaemon, Inbound, Receiving, Seated, Sending, shutdown_daemon,
    };
    pub(crate) mod hello {
        pub(crate) use miso_client::{Standing, Target};
    }
}
pub(crate) use miso_core::command;
pub use miso_core::config;
pub mod daemon;
pub(crate) use miso_core::file_search;
pub(crate) use miso_core::fs_private;
pub(crate) use miso_core::git_command;
pub(crate) use miso_core::git_snapshot;
pub(crate) use miso_core::hash;
pub use miso_core::identity;
pub(crate) use miso_core::input_limits;
pub use miso_core::instructions;
pub use miso_core::keymap;
pub mod logging;
pub mod mcp;
pub use miso_core::model_catalog;
pub use miso_core::project;
pub use miso_core::prompt;
pub(crate) mod protocol {
    pub(crate) use miso_client::{
        AttachParams, Catalogs, ChildSnapshot, ClientCall, ClientMessage, HelloResult,
        MAX_LINE_BYTES, MAX_TITLE_CHARS, OpenParams, OpenStart, Opened, Reader, ReloadParams,
        RequestParams, RpcError, SandboxBackend, SandboxStatus, SendError, ServerError,
        ServerMessage, ServerResult, SessionEntry, SessionsParams, Snapshot, Unfollowable, Update,
        Writer, progress,
    };
    #[cfg(test)]
    pub(crate) use miso_client::{
        FilesParams, GitParams, HelloParams, Incoming, ShutdownParams, test_build_id,
    };
}
pub mod provider;
pub mod session_store {
    pub use miso_session::{SessionStore, SessionStoreError};
    #[cfg(test)]
    pub(crate) use miso_session::{StoredSession, seed_record, test_origin};
    pub(crate) mod log {
        pub(crate) use miso_core::session_log::{LogLine, Seq};
        pub(crate) use miso_session::{LogError, read_log};
        #[cfg(test)]
        pub(crate) use miso_session::{
            SessionLog, WriterFaults, WriterPause, replay_log, seed_log,
        };
    }
}
pub use miso_core::skills;
pub mod startup {
    pub use miso_session::{Startup, StartupError, map_live_session_error, resolve_startup};
}
pub mod tool;
pub mod ui;
