//! App views: typed props over a slice of the Session, plus the UI state they depend on.

mod activity;
mod agent_blocks;
pub(crate) mod agent_header;
mod checklist;
pub(crate) mod config_settings;
pub(crate) mod config_status;
pub(crate) mod footer;
mod inspector;
mod mode_line;
mod permissions;
pub(crate) mod projection;
mod status_bar;
mod stream_section;
pub(crate) mod text;
pub(crate) mod thinking_indicator;
mod tool_progress;

pub(crate) use activity::{Activity, ActivityProps};
pub(crate) use agent_blocks::{AgentBlocksProps, AgentBlocksView};
#[cfg(test)]
pub(crate) use checklist::content_lines;
pub(crate) use checklist::{ChecklistProps, ChecklistView, lines_over};
pub(crate) use config_status::{ConfigStatusProps, StatusStartup};
pub(crate) use inspector::{InspectorProps, InspectorView};
pub(crate) use mode_line::ModeLineProps;
#[cfg(test)]
pub(crate) use permissions::lines as permissions_lines;
pub(crate) use permissions::{
    PermissionsData, PermissionsProps, PermissionsSources, PermissionsView,
};
pub(crate) use status_bar::StatusBarProps;
pub(crate) use stream_section::{StreamProps, StreamSection, SyncInputs};
#[cfg(test)]
pub(crate) use tool_progress::tool_progress_output;
