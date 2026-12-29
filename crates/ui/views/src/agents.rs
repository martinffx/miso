//! What the UI draws about child (delegated) sessions, from the Stores: the `/agents` picker rows
//! and the Agent List's order.
//!
//! The children and their launch order are the Agent Store's children slice; the inspected child
//! is a UI Store fact. This module holds the pure decisions over them: [`agent_rows`] and
//! [`picker_items`].

use super::slash::PickerItem;
use miso_core::types::SessionKind;
use miso_core::view_state::ListCursor;
use miso_ui_components::agent_header::status;
use miso_ui_store::agent::{AgentState, children_in_launch_order};
use miso_ui_store::screen::listed;
use uuid::Uuid;

/// The children the Agent List shows, in launch order: every child with no outcome yet, and the
/// Viewed Agent and the highlighted one whatever their state. Any other child that settled has no
/// row. The one list drawing and navigation agree on.
pub(crate) fn agent_rows(
    agent: &AgentState,
    viewed: Option<Uuid>,
    cursor: Option<ListCursor>,
) -> Vec<Uuid> {
    children_in_launch_order(agent)
        .into_iter()
        .filter(|view| listed(view, viewed, cursor))
        .map(|view| view.session().id())
        .collect()
}

/// Items for the `/agents` picker: one per child, in launch order.
pub(crate) fn picker_items(agent: &AgentState) -> Vec<PickerItem> {
    children_in_launch_order(agent)
        .into_iter()
        .filter_map(|view| {
            let SessionKind::Delegated(metadata) = view.session().kind() else {
                return None;
            };
            let description = if view.outcome().is_none() {
                "running · Enter inspect".to_string()
            } else {
                format!("{} · Enter inspect", status(view.outcome()))
            };
            let mut item = PickerItem::new(
                view.session().id().to_string(),
                &metadata.label,
                description,
            );
            item.agent_badge = Some((metadata.definition.clone(), metadata.color));
            Some(item)
        })
        .collect()
}

#[cfg(test)]
mod tests;
