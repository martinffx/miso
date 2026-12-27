//! Aliases for the Agent's crates while the Daemon and ACP wait in `src/`.

#[cfg(test)]
pub(crate) mod agent_loop {
    pub(crate) mod feed_driver {
        pub(crate) use miso_agent::{LoopFeed, Scenario};
    }
}
#[cfg(test)]
pub(crate) mod file_reference {
    pub(crate) use miso_agent::{
        ParsedFileReference, parse_file_references, parse_file_references_with_catalog,
    };
}
pub(crate) mod live_session {
    pub(crate) use miso_core::session_log::{LOG_WRITE_FAILED, stored_model};
    pub(crate) use miso_session::StartupSessionMode;
    pub(crate) mod attach {
        pub(crate) use miso_core::session_log::SessionUpdate;
    }
}
pub(crate) use miso_core::definitions;
pub(crate) use miso_core::mcp_permissions;
pub(crate) use miso_core::protocol;
pub(crate) use miso_core::question;
pub(crate) use miso_core::replica;
pub(crate) use miso_core::shell_permissions;
pub(crate) mod shell {
    #[cfg(test)]
    pub(crate) use miso_core::shell::Justification;
    pub(crate) use miso_core::shell::ShellOutputChunk;
    #[cfg(test)]
    pub(crate) use miso_core::shell::ShellResult;
}
pub(crate) use miso_core::todo;
pub(crate) use miso_core::types;
