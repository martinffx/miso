//! What the UI draws about child (delegated) sessions, from the Stores: the `/agents` picker rows,
//! the inspector's props and the inspector's own scroll.
//!
//! The children, their launch order and delivered results are the Agent Store's children slice;
//! the hidden children and the inspected child are UI Store facts. This module holds the pure
//! decisions over them: [`picker_items`], [`sibling`], [`toggle_hidden`] and [`inspector_props`].

use super::slash::PickerItem;
use crate::agent::types::SessionKind;
use crate::ui::store::agent::{AgentState, AgentStore, ChildView, child, children_in_launch_order};
use crate::ui::store::ui::{UiAction, UiState};
use crate::ui::store::{Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{OutcomeKind, status};
use crate::ui::views::{InspectorProps, Verbosity};
use uuid::Uuid;

/// Where the inspector's transcript starts. `End` counts rows up from the bottom and exists only
/// until the first draw gives an extent to resolve it against; after that the scroll is a fixed
/// row, so the inspector does not follow a transcript that keeps growing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scroll {
    /// This many rows below the top.
    Top(usize),
    /// This many rows above the bottom, of an extent not yet drawn.
    End(usize),
}

/// The inspector's own state: the one owner of its scroll. The Inspector Component clamps it in
/// its draw; nothing else reads or writes it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InspectorState {
    scroll: Scroll,
    /// The greatest first row that filled the body at the last draw; `None` until the first draw.
    drawn: Option<usize>,
}

impl Default for Scroll {
    fn default() -> Self {
        Self::Top(0)
    }
}

/// What can happen to the inspector's scroll. The Inspector Component maps keys to these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorMsg {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

impl InspectorState {
    const PAGE: usize = 10;

    /// Moves the scroll by `msg`, against the extent of the last draw once there is one.
    pub(crate) fn update(&mut self, msg: InspectorMsg) {
        self.scroll = match (msg, self.scroll) {
            (InspectorMsg::Home, _) => Scroll::Top(0),
            (InspectorMsg::End, _) => match self.drawn {
                Some(max) => Scroll::Top(max),
                None => Scroll::End(0),
            },
            (InspectorMsg::Up, scroll) => self.toward_top(scroll, 1),
            (InspectorMsg::PageUp, scroll) => self.toward_top(scroll, Self::PAGE),
            (InspectorMsg::Down, scroll) => self.toward_end(scroll, 1),
            (InspectorMsg::PageDown, scroll) => self.toward_end(scroll, Self::PAGE),
        };
    }

    fn clamp_row(&self, row: usize) -> usize {
        self.drawn.map_or(row, |max| row.min(max))
    }

    fn toward_top(&self, scroll: Scroll, rows: usize) -> Scroll {
        match scroll {
            Scroll::Top(at) => Scroll::Top(self.clamp_row(at).saturating_sub(rows)),
            Scroll::End(at) => Scroll::End(at.saturating_add(rows)),
        }
    }

    fn toward_end(&self, scroll: Scroll, rows: usize) -> Scroll {
        match scroll {
            Scroll::Top(at) => Scroll::Top(self.clamp_row(self.clamp_row(at).saturating_add(rows))),
            Scroll::End(at) => Scroll::End(at.saturating_sub(rows)),
        }
    }

    /// A draw showed a transcript that scrolls at most `max_scroll` rows: resolve any pending
    /// `End` against it, clamp to it, and keep it as the extent later keys clamp against.
    /// Returns the first row to draw.
    pub(crate) fn drawn(&mut self, max_scroll: usize) -> usize {
        let row = match self.scroll {
            Scroll::Top(rows) => rows.min(max_scroll),
            Scroll::End(rows) => max_scroll.saturating_sub(rows),
        };
        self.scroll = Scroll::Top(row);
        self.drawn = Some(max_scroll);
        row
    }
}

/// The ids of the Agent Rows, in launch order: every child with no outcome yet, and the Viewed
/// Agent whatever its state. A child that settled without being viewed has no row. The one list
/// drawing and navigation agree on.
pub(crate) fn agent_rows(agent: &AgentState, viewed: Option<Uuid>) -> Vec<Uuid> {
    children_in_launch_order(agent)
        .into_iter()
        .filter(|view| view.outcome().is_none() || viewed == Some(view.session().id()))
        .map(|view| view.session().id())
        .collect()
}

/// The child after (`forward`) or before `from` in launch order, wrapping around; `None` if
/// `from` is not a known child.
pub(crate) fn sibling(agent: &AgentState, from: Uuid, forward: bool) -> Option<Uuid> {
    let ids: Vec<Uuid> = children_in_launch_order(agent)
        .iter()
        .map(|view| view.session().id())
        .collect();
    let index = ids.iter().position(|id| *id == from)?;
    let next = if forward {
        (index + 1) % ids.len()
    } else {
        (index + ids.len() - 1) % ids.len()
    };
    Some(ids[next])
}

/// Shows or hides child `id` in the Agent Rows; reports whether it did (and so whether the
/// picker needs refreshing). A no-op for a child that is unknown or has settled: only a
/// still-running agent can be hidden.
pub(crate) fn toggle_hidden(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, id: Uuid) -> bool {
    let running = child(agent.borrow().state(), id).is_some_and(|view| view.outcome().is_none());
    if running {
        ui.borrow_mut().dispatch(UiAction::ToggleChildHidden(id));
    }
    running
}

/// Props for the inspector view over the child `inspected`, or `None` if the inspector isn't
/// open. `tick` is passed on only while the child is not settled, so idle ticks change nothing.
pub(crate) fn inspector_props(
    agent: &AgentState,
    inspected: Option<Uuid>,
    width: u16,
    tick: usize,
    theme: &UiTheme,
    verbosity: Verbosity,
) -> Option<InspectorProps> {
    let view = child(agent, inspected?);
    let outcome = view.and_then(ChildView::outcome).map(OutcomeKind::from);
    // The title pulses while the child runs; the view decides itself whether the transcript
    // also needs the tick.
    let animated = outcome.is_none();
    Some(InspectorProps {
        child: view.map(|view| view.session().clone()),
        outcome,
        width,
        tick: if animated { tick } else { 0 },
        theme: theme.clone(),
        verbosity,
    })
}

/// Items for the `/agents` picker: one per child, in launch order.
pub(crate) fn picker_items(agent: &AgentState, ui: &UiState) -> Vec<PickerItem> {
    children_in_launch_order(agent)
        .into_iter()
        .filter_map(|view| {
            let SessionKind::Delegated(metadata) = view.session().kind() else {
                return None;
            };
            let description = if view.outcome().is_none() {
                format!(
                    "running · {} · Space toggle · Enter inspect",
                    if ui.hidden_children.contains(&view.session().id()) {
                        "hidden"
                    } else {
                        "visible"
                    }
                )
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
