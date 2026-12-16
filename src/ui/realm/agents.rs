//! What the UI draws about child (delegated) sessions, from the Stores: the `/agents` picker rows,
//! the inspector's props and the inspector's own scroll.
//!
//! The children and their launch order are the Agent Store's children slice; the inspected child
//! is a UI Store fact. This module holds the pure decisions over them: [`agent_rows`],
//! [`picker_items`] and [`inspector_props`].

use super::slash::PickerItem;
use crate::agent::types::SessionKind;
use crate::ui::store::agent::{AgentState, ChildView, child, children_in_launch_order};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{OutcomeKind, status};
use crate::ui::views::{InspectorProps, Verbosity};
use uuid::Uuid;

/// Where the inspector's transcript starts: at the latest output, moving with it, or held at a
/// row the user scrolled to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Scroll {
    /// The newest rows show, and new output moves the view.
    #[default]
    Following,
    /// This many rows below the top; new output leaves it in place. A width change rewraps the rows,
    /// so the same row can show other text, and a row at or past the new bottom follows again.
    Held(usize),
}

/// The inspector's own state: the one owner of its scroll. The Inspector Component clamps it in
/// its draw; nothing else reads or writes it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InspectorState {
    scroll: Scroll,
    /// The greatest first row that filled the body at the last draw; `None` until the first draw.
    drawn: Option<usize>,
}

/// What can happen to the inspector's scroll. The Inspector Component maps keys to these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorMsg {
    PageUp,
    PageDown,
    Home,
    End,
}

impl InspectorState {
    const PAGE: usize = 10;

    /// Moves the scroll by `msg`, against the extent of the last draw once there is one. A page
    /// up or Home holds the view; End, or a page down that reaches the bottom, follows again.
    pub(crate) fn update(&mut self, msg: InspectorMsg) {
        self.scroll = match (msg, self.scroll) {
            (InspectorMsg::Home, _) => Scroll::Held(0),
            (InspectorMsg::End, _) => Scroll::Following,
            // Before the first draw of a view there is no bottom to page up from.
            (InspectorMsg::PageUp, Scroll::Following) if self.drawn.is_none() => Scroll::Following,
            (InspectorMsg::PageUp, scroll) => {
                Scroll::Held(self.row_of(scroll).saturating_sub(Self::PAGE))
            }
            (InspectorMsg::PageDown, Scroll::Following) => Scroll::Following,
            (InspectorMsg::PageDown, Scroll::Held(at)) => {
                let row = self.row_of(Scroll::Held(at)).saturating_add(Self::PAGE);
                match self.drawn {
                    Some(max) if row >= max => Scroll::Following,
                    _ => Scroll::Held(row),
                }
            }
        };
    }

    /// The row `scroll` shows first, against the extent of the last draw.
    fn row_of(&self, scroll: Scroll) -> usize {
        let max = self.drawn;
        match scroll {
            Scroll::Following => max.unwrap_or(0),
            Scroll::Held(at) => max.map_or(at, |max| at.min(max)),
        }
    }

    /// A draw showed a transcript that scrolls at most `max_scroll` rows: resolve the scroll
    /// against it and keep it as the extent later keys clamp against. A held row at or past the
    /// bottom follows again. Returns the first row to draw.
    pub(crate) fn drawn(&mut self, max_scroll: usize) -> usize {
        if let Scroll::Held(row) = self.scroll
            && row >= max_scroll
        {
            self.scroll = Scroll::Following;
        }
        self.drawn = Some(max_scroll);
        match self.scroll {
            Scroll::Following => max_scroll,
            Scroll::Held(row) => row,
        }
    }
}

/// The children the Agent List shows, in launch order: every child with no outcome yet, and the
/// Viewed Agent whatever its state. A child that settled without being viewed has no row. The one
/// list drawing and navigation agree on.
pub(crate) fn agent_rows(agent: &AgentState, viewed: Option<Uuid>) -> Vec<Uuid> {
    children_in_launch_order(agent)
        .into_iter()
        .filter(|view| view.outcome().is_none() || viewed == Some(view.session().id()))
        .map(|view| view.session().id())
        .collect()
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
