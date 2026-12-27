//! Components: typed Props over a slice of the Session, plus the UI state they depend on, and
//! what draws them.
//!
//! A miso-free kit: the pieces a View keeps between frames.
//!
//! - **Memo**: a cached value that recomputes only when its dependencies are not `Same` as last time.
//! - **ScrollList**: a scrollable list with a selection.
//!
//! `memo` and `scroll_list` import only `crate::identity`, so they can move into their own crate
//! unchanged.

mod activity;
pub(crate) mod agent_header;
mod agent_rows;
pub(crate) mod banner;
mod checklist;
pub(crate) mod exit_summary;
pub(crate) mod footer;
pub(crate) mod mcp_servers;
mod mcp_status;
mod memo;
mod mode_line;
mod permissions;
pub(crate) mod projection;
mod scroll_list;
mod status_bar;
mod stream_section;
pub(crate) mod text;
pub mod theme;
pub(crate) mod thinking_indicator;
mod tool_progress;
pub(crate) mod transcript;

pub(crate) use activity::{Activity, ActivityProps};
pub(crate) use agent_rows::{AgentRow, AgentRowsProps, AgentRowsView};
#[cfg(test)]
pub(crate) use checklist::content_lines;
pub(crate) use checklist::{ChecklistProps, ChecklistView, lines_over};
pub(crate) use footer::ModeLineKeys;
pub(crate) use mcp_status::McpStatusView;
pub use memo::Memo;
pub(crate) use mode_line::ModeLineProps;
#[cfg(test)]
pub(crate) use permissions::lines as permissions_lines;
pub(crate) use permissions::{
    PermissionsData, PermissionsProps, PermissionsSources, PermissionsView, SessionRules,
};
pub(crate) use projection::Verbosity;
pub use scroll_list::ScrollList;
pub(crate) use status_bar::StatusBarProps;
pub(crate) use stream_section::{StreamProps, StreamSection, SyncInputs};
#[cfg(test)]
pub(crate) use tool_progress::tool_progress_output;
