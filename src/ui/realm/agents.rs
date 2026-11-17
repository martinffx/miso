//! Everything the UI knows about running and recently-finished child
//! (delegated) sessions: their rendered content, tool progress, errors,
//! visibility, launch order, and the "drill into one agent" inspector.
//!
//! This module owns the *state* ([`AgentViews`]) and the pure decisions
//! derived from it: [`AgentViews::sync`] reads the children nested in the
//! published root Session and keeps the state that belongs to the UI
//! (launch order, visibility, delivery); [`AgentViews::inspect_key`]
//! turns a keypress into an [`InspectAction`] without sending anything;
//! [`AgentViews::inspector_props`] and [`AgentViews::blocks_facts`] compute
//! what to draw. `Model` (`model.rs`) keeps every side effect that follows:
//! moving focus, sending commands, and refreshing the agent picker.
//!
//! Every child known to the UI lives in a single `HashMap<Uuid, ChildView>`
//! ([`AgentViews::children`]). Whether a child's result has been delivered is
//! one fact, the `delivered` set: [`AgentViews::sync`] inserts a child first
//! seen already settled, and [`AgentViews::record_delivered_results`] inserts
//! one whose `DelegatedResult` turn reached the root, so nothing rescans the
//! root's turns per render.

use std::collections::HashMap;

use uuid::Uuid;

use super::slash::PickerItem;
use crate::agent::types::{RunOutcome, Session, SessionKind, Turn};
use crate::identity::Same;
use crate::ui::theme::UiTheme;
use crate::ui::views::InspectorProps;
use crate::ui::views::agent_header::{OutcomeKind, status};

#[derive(Debug)]
struct Inspector {
    session_id: uuid::Uuid,
}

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

/// Everything tracked for one child (delegated) session, keyed by its
/// session id in [`AgentViews::children`].
#[derive(Debug)]
struct ChildView {
    /// The child's latest Session as the root lists it. Its live state carries the tool progress
    /// and the error shown for the child.
    session: Session,
    /// Assigned once, the first time this child is seen, so agents display
    /// in launch order rather than by their (effectively random) UUID.
    launch_seq: u64,
    /// The outcome the root recorded in its `DelegatedResult` attribution for
    /// this child. Takes precedence over the outcome in the child's own
    /// Session (see [`ChildView::outcome`]) so the view's cached `session` is
    /// never rewritten.
    delivered_outcome: Option<RunOutcome>,
}

impl ChildView {
    /// The outcome to display: the root's delivered attribution if recorded,
    /// otherwise whatever the child's own latest Session shows.
    fn outcome(&self) -> Option<&RunOutcome> {
        self.delivered_outcome
            .as_ref()
            .or_else(|| self.session.delegation().and_then(|d| d.outcome()))
    }
}

/// What a keypress should do while the inspector is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectAction {
    /// Handled internally (switched to a sibling), or there was
    /// no open inspector to act on.
    None,
    /// Esc: the inspector just closed. `Model` returns focus to the
    /// composer.
    Close,
    /// Ctrl-C: stop the viewed child. the inspector component sends the scoped cancel.
    Cancel(uuid::Uuid),
}

/// Everything the UI knows about running/recently-finished child sessions,
/// and the inspector drilled into one of them. Fields are private; `Model`
/// reaches this state only through the `pub(super)` methods below.
#[derive(Debug, Default)]
pub(super) struct AgentViews {
    children: HashMap<uuid::Uuid, ChildView>,
    // Not part of `ChildView`: it must keep counting up across the
    // lifetime of `AgentViews`, not reset per child, so every child that
    // has ever launched gets a distinct sequence number.
    next_launch_seq: u64,
    inspector: Option<Inspector>,
    /// Running children the user hid from the agent blocks.
    hidden: imbl::HashSet<uuid::Uuid>,
    /// Children whose result the root has delivered, or that were first seen already settled.
    /// A delivered child drops out of the agent blocks but stays known (picker, inspector).
    /// Only ever grows until [`AgentViews::clear`].
    delivered: imbl::HashSet<uuid::Uuid>,
}

impl AgentViews {
    /// Drops every child's state and closes the inspector, e.g. on a new
    /// root session (`/clear`). Returns whether the inspector was open, so
    /// `Model` can decide whether to return focus to the composer.
    ///
    /// Launch order no longer survives a clear: before this unification,
    /// `agent_launch_order` (and its sequence counter) intentionally
    /// outlived `clear()`, so a UUID that improbably reappeared in a later
    /// session would keep its old order and the sequence counter never
    /// restarted at zero. The epic plan (T3) named that survival as one of
    /// the impossible states this single-map unification removes: a fresh
    /// root session now starts every child's launch order from scratch.
    pub(super) fn clear(&mut self) -> bool {
        let was_inspecting = self.inspector.take().is_some();
        self.children.clear();
        self.hidden.clear();
        self.delivered.clear();
        self.next_launch_seq = 0;
        was_inspecting
    }

    /// Reads the children nested in the root Session, in launch order, and reports whether any
    /// child's state changed. A known child whose Session is unchanged keeps its caches; the UI
    /// keeps its own launch sequence, visibility and delivery.
    pub(super) fn sync(&mut self, listed: &imbl::Vector<(uuid::Uuid, Session)>) -> bool {
        let mut changed = false;
        for (owner, session) in listed {
            // A child view only ever holds a delegated session: one without delegation metadata
            // isn't a child's, so it's dropped here rather than trusted by every reader.
            if session.delegation().is_none() || session.id() != *owner {
                continue;
            }
            let existing = self.children.get(owner);
            if existing.is_some_and(|view| view.session.same(session)) {
                continue;
            }
            let settled = session.delegation().is_some_and(|d| d.is_settled());
            let launch_seq = existing.map_or_else(
                || {
                    let sequence = self.next_launch_seq;
                    self.next_launch_seq += 1;
                    sequence
                },
                |view| view.launch_seq,
            );
            let delivered_outcome = existing.and_then(|view| view.delivered_outcome.clone());
            // A brand-new child whose very first Session already carries an outcome (no prior
            // running observation) is never shown in the live viewport: it counts as delivered.
            if existing.is_none() && settled {
                self.delivered.insert(*owner);
            }
            self.children.insert(
                *owner,
                ChildView {
                    session: session.clone(),
                    launch_seq,
                    delivered_outcome,
                },
            );
            changed = true;
        }
        changed
    }

    /// Reconciles child state against a durable `DelegatedResult` turn on
    /// the root session: marks that child delivered (possibly straight from running, when the
    /// root's turn is observed before the child's settling version), and keeps the child's own
    /// outcome even if a later root compaction removes the turn. Returns whether any child's
    /// delivered status or outcome changed.
    pub(super) fn record_delivered_results(&mut self, root: &Session) -> bool {
        let mut changed = false;
        for turn in root.turns() {
            if let Turn::DelegatedResult(delegated) = &**turn {
                let result = delegated.attribution();
                if let Some(view) = self.children.get_mut(&result.child_session_id) {
                    changed |= self.delivered.insert(result.child_session_id).is_none();
                    if view.delivered_outcome.as_ref() != Some(&result.outcome) {
                        view.delivered_outcome = Some(result.outcome.clone());
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// The children ordered by launch, with the session id breaking ties.
    fn in_launch_order(&self) -> Vec<&ChildView> {
        let mut views: Vec<&ChildView> = self.children.values().collect();
        views.sort_by_key(|view| (view.launch_seq, view.session.id()));
        views
    }

    pub(super) fn has_children(&self) -> bool {
        !self.children.is_empty()
    }

    /// The label of child `id`'s current delegation, if any, used to name
    /// the Waiting Session on the prompt chip.
    pub(super) fn session_label(&self, id: uuid::Uuid) -> Option<&str> {
        self.children
            .get(&id)
            .and_then(|view| view.session.delegation())
            .map(|metadata| metadata.label.as_str())
    }

    /// Shows or hides child `id` in the viewport; reports whether it did
    /// (and so whether the picker needs refreshing). A no-op for a child
    /// that doesn't exist or has already settled — matches production: only
    /// a still-running agent can be hidden.
    pub(super) fn toggle_hidden(&mut self, id: uuid::Uuid) -> bool {
        let Some(view) = self.children.get_mut(&id) else {
            return false;
        };
        let can_toggle = view.outcome().is_none();
        if can_toggle && self.hidden.remove(&id).is_none() {
            self.hidden.insert(id);
        }
        can_toggle
    }

    #[cfg(test)]
    pub(super) fn is_inspecting(&self) -> bool {
        self.inspector.is_some()
    }

    pub(super) fn open_inspector(&mut self, session_id: uuid::Uuid) {
        self.inspector = Some(Inspector { session_id });
    }

    pub(super) fn close_inspector(&mut self) {
        self.inspector = None;
    }

    /// See [`InspectAction`].
    pub(super) fn inspect_key(&mut self, key: tuirealm::event::KeyEvent) -> InspectAction {
        use tuirealm::event::{Key, KeyModifiers};
        let Some(session_id) = self.inspector.as_ref().map(|view| view.session_id) else {
            return InspectAction::None;
        };
        match key.code {
            Key::Esc => {
                self.inspector = None;
                return InspectAction::Close;
            }
            Key::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return InspectAction::Cancel(session_id);
            }
            Key::Left | Key::Right => {
                let items = self.picker_items();
                if let Some(index) = items.iter().position(|i| i.value == session_id.to_string()) {
                    let next = if key.code == Key::Right {
                        (index + 1) % items.len()
                    } else {
                        (index + items.len() - 1) % items.len()
                    };
                    if let Ok(id) = items[next].value.parse()
                        && let Some(view) = self.inspector.as_mut()
                    {
                        view.session_id = id;
                    }
                }
            }
            _ => {}
        }
        InspectAction::None
    }

    /// The child the inspector is showing, or `None` if it is closed or the child is unknown.
    pub(super) fn inspected(&self) -> Option<uuid::Uuid> {
        let inspector = self.inspector.as_ref()?;
        Some(self.children.get(&inspector.session_id)?.session.id())
    }

    /// Props for the inspector view over the viewed child, or `None` if the inspector isn't open.
    /// `tick` is passed on only while the child is not settled, so idle ticks change nothing.
    pub(super) fn inspector_props(
        &self,
        width: u16,
        tick: usize,
        theme: &UiTheme,
    ) -> Option<InspectorProps> {
        let inspector = self.inspector.as_ref()?;
        let child = self.children.get(&inspector.session_id);
        let outcome = child.and_then(|view| view.outcome()).map(OutcomeKind::from);
        // The title pulses while the child runs; the view decides itself whether the transcript
        // also needs the tick.
        let animated = outcome.is_none();
        Some(InspectorProps {
            child: child.map(|view| view.session.clone()),
            outcome,
            width,
            tick: if animated { tick } else { 0 },
            theme: theme.clone(),
        })
    }

    /// Items for the `/agents` picker: one per child, in launch order.
    pub(super) fn picker_items(&self) -> Vec<PickerItem> {
        self.in_launch_order()
            .into_iter()
            .filter(|view| matches!(view.session.kind(), SessionKind::Delegated(_)))
            .map(|view| {
                let d = match view.session.kind() {
                    SessionKind::Delegated(metadata) => metadata,
                    SessionKind::Root { .. } => {
                        unreachable!("filtered to delegated sessions above")
                    }
                };
                let description = if view.outcome().is_none() {
                    format!(
                        "running · {} · Space toggle · Enter inspect",
                        if self.hidden.contains(&view.session.id()) {
                            "hidden"
                        } else {
                            "visible"
                        }
                    )
                } else {
                    format!("{} · Enter inspect", status(view.outcome()))
                };
                let mut item =
                    PickerItem::new(view.session.id().to_string(), &d.label, description);
                item.agent_badge = Some((d.definition.clone(), d.color));
                item
            })
            .collect()
    }

    /// Running children the user hid.
    pub(crate) fn hidden(&self) -> imbl::HashSet<Uuid> {
        self.hidden.clone()
    }

    /// Children whose result already landed in the root's turns, or that were first seen already
    /// settled.
    pub(crate) fn delivered(&self) -> imbl::HashSet<Uuid> {
        self.delivered.clone()
    }
}

#[cfg(test)]
mod tests;
