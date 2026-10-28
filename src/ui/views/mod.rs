//! App views: typed props over a slice of the Session, plus the UI state they depend on.

mod activity;
mod stream_section;

pub(crate) use activity::{Activity, ActivityProps, ActivityView};
pub(crate) use stream_section::{StreamSection, StreamSectionView, SyncInputs};
