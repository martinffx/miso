//! What the UI draws about child (delegated) sessions, from the Stores: the `/agents` picker rows
//! and the Agent List's order.
//!
//! The children and their launch order are the Agent Store's children slice; the inspected child
//! is a UI Store fact. This module holds the pure decisions over them: [`agent_rows`],
//! [`picker_items`] and what is said of a child that is not loaded, [`pending_text`].

use super::slash::PickerItem;
use miso_core::view_state::ListCursor;
use miso_ui_components::agent_header::status;
use miso_ui_store::agent::{AgentState, History, children_in_launch_order};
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
        .map(|view| view.id())
        .collect()
}

/// Items for the `/agents` picker: one per child, in launch order.
pub(crate) fn picker_items(agent: &AgentState) -> Vec<PickerItem> {
    children_in_launch_order(agent)
        .into_iter()
        .map(|view| {
            let description = if view.outcome().is_none() {
                "running · Enter inspect".to_string()
            } else {
                format!("{} · Enter inspect", status(view.outcome()))
            };
            let mut item = PickerItem::new(view.id().to_string(), view.label(), description);
            item.agent_badge = Some((view.definition().to_owned(), view.color()));
            item
        })
        .collect()
}

/// What stands in place of a child's Session while the store does not hold it.
pub(crate) fn pending_text(history: &History) -> Option<String> {
    match history {
        History::Loaded(_) => None,
        History::Listed | History::Loading => Some("Loading…".to_owned()),
        History::Failed(reason) => Some(format!(
            "Could not load this Subagent: {reason}. View it again to retry."
        )),
    }
}

#[cfg(test)]
mod tests;
