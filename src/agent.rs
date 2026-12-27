//! Aliases for the Agent's crates while the Daemon and ACP wait in `src/`.

pub(crate) mod live_session {
    pub(crate) use miso_core::session_log::stored_model;
    pub(crate) use miso_session::StartupSessionMode;
}
pub(crate) use miso_core::definitions;
pub(crate) use miso_core::protocol;
pub(crate) use miso_core::shell_permissions;
#[cfg(test)]
pub(crate) use miso_core::todo;
pub(crate) use miso_core::types;
