//! App views: typed props over a slice of the Session, plus the UI state they depend on.

mod activity;
mod agent_blocks;
mod checklist;
mod inspector;
mod mode_line;
mod permissions;
mod status_bar;
mod stream_section;
mod tool_progress;

pub(crate) use activity::{Activity, ActivityProps};
pub(crate) use agent_blocks::{AgentBlocksProps, AgentBlocksView};
pub(crate) use checklist::{ChecklistProps, ChecklistView};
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
