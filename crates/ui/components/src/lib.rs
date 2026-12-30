//! Components: typed Props over a slice of the Session, plus the UI state they depend on, and
//! what draws them.
//!
//! A miso-free kit: the pieces a View keeps between frames.
//!
//! - **Memo**: a cached value that recomputes only when its dependencies are not `Same` as last time.
//! - **ScrollList**: a scrollable list with a selection.
//!
//! `memo` and `scroll_list` import only `miso_core::identity`, so they can move into their own crate
//! unchanged.

mod activity;
pub mod agent_header;
mod agent_rows;
pub mod banner;
mod checklist;
pub mod context;
pub mod exit_summary;
pub mod footer;
pub mod logo;
mod markdown;
pub mod mcp_servers;
mod mcp_status;
mod memo;
mod mode_line;
mod permissions;
pub mod projection;
mod scroll_list;
mod status_bar;
pub mod text;
pub mod theme;
pub mod thinking_indicator;
mod tool_progress;
pub mod transcript;
pub mod usage;

pub use activity::{Activity, ActivityProps};
pub use agent_rows::{AgentRow, AgentRowsProps, AgentRowsView};
#[cfg(any(test, feature = "test-support"))]
pub use checklist::content_lines;
pub use checklist::{ChecklistProps, ChecklistView, lines_over};
pub use footer::ModeLineKeys;
pub use markdown::render_html;
pub use markdown::review::review_rows;
pub use mcp_status::McpStatusView;
pub use memo::Memo;
pub use mode_line::ModeLineProps;
#[cfg(any(test, feature = "test-support"))]
pub use permissions::lines as permissions_lines;
pub use permissions::{
    PermissionsData, PermissionsProps, PermissionsSources, PermissionsView, SessionRules,
};
pub use scroll_list::ScrollList;
pub use status_bar::StatusBarProps;
pub use tool_progress::tool_progress_output;
