//! App views: typed props over a slice of the Session, plus the UI state they depend on.

mod activity;
mod agent_blocks;
mod checklist;
mod inspector;
mod mode_line;
mod status_bar;
mod stream_section;

pub(crate) use activity::{Activity, ActivityProps, ActivityView};
pub(crate) use agent_blocks::{AgentBlocksProps, AgentBlocksView};
pub(crate) use checklist::{ChecklistProps, ChecklistView};
pub(crate) use inspector::{InspectorProps, InspectorView};
pub(crate) use mode_line::{ModeLineProps, ModeLineView};
pub(crate) use status_bar::{StatusBarProps, StatusBarView};
pub(crate) use stream_section::{StreamSection, StreamSectionView, SyncInputs};
