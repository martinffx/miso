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
use std::sync::Arc;

use super::slash::PickerItem;
use super::text::sanitize_terminal_text;
use crate::agent::types::{
    AgentColor, Item, ReasoningItemStatus, RunOutcome, Session, SessionKind, ToolItemStatus, Turn,
};
use crate::identity::{Same, same_vec_by};
use crate::ui::component::Memo;
use crate::ui::store::ui::AgentBlocksFacts;
use crate::ui::theme::UiTheme;
use crate::ui::views::InspectorProps;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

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

/// The last `count` non-blank lines of `rendered`, copying only as much of its end as needed.
pub(crate) fn last_non_blank_lines(
    rendered: &super::projection::RenderedSession,
    count: usize,
) -> Vec<Line<'static>> {
    let mut window = count.max(16);
    loop {
        let mut lines: Vec<_> = rendered
            .tail(window)
            .into_iter()
            .filter(|line| !line.to_string().trim().is_empty())
            .collect();
        if lines.len() >= count || window >= rendered.len() {
            lines.drain(..lines.len().saturating_sub(count));
            return lines;
        }
        window *= 2;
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
    /// Ctrl-C: stop the viewed child. `Model` sends the scoped cancel.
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

    /// The UI state that selects which children the agent blocks show; the children themselves
    /// come from the Session.
    pub(super) fn blocks_facts(&self, tick: usize) -> AgentBlocksFacts {
        AgentBlocksFacts {
            hidden: self.hidden.clone(),
            delivered: self.delivered.clone(),
            tick,
        }
    }
}

/// The live output of the running tools of `session`, read from its live state. A tool that is no
/// longer running has none to show.
pub(crate) fn running_tool_output(
    session: &Session,
) -> HashMap<uuid::Uuid, Vec<crate::agent::shell::ShellOutputChunk>> {
    session
        .live()
        .tool_progress()
        .iter()
        .filter(|(id, _)| tool_is_running(session, **id))
        .map(|(id, progress)| (*id, progress_chunks(progress)))
        .collect()
}

/// Whether a reasoning item is still running, so the child's lines read the thinking tick.
/// False otherwise, so a cache keyed on this (rather than the raw tick counter) stays valid
/// across idle ticks.
pub(crate) fn session_needs_tick_reprojection(session: &Session) -> bool {
    turns_need_tick_reprojection(session.turns())
}

fn turns_need_tick_reprojection(turns: &imbl::Vector<Arc<Turn>>) -> bool {
    turns.iter().any(|turn| match &**turn {
        Turn::Assistant(assistant) => assistant.items().iter().any(|item| {
            matches!(
                &**item,
                Item::Reasoning(thinking) if thinking.status() == ReasoningItemStatus::Running
            )
        }),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => false,
    })
}

/// The turns of a Session as a [`Memo`] key. Turns change only by copy-on-write, so the same
/// vector with the same turn pointers holds the same turns; anything else counts as changed.
pub(crate) struct SessionTurns(imbl::Vector<Arc<Turn>>);

impl SessionTurns {
    pub(crate) fn of(session: &Session) -> Self {
        Self(session.turns().clone())
    }

    /// [`session_needs_tick_reprojection`] for these turns, which are all it reads.
    pub(crate) fn need_tick_reprojection(&self) -> bool {
        turns_need_tick_reprojection(&self.0)
    }
}

impl Same for SessionTurns {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.0, &other.0, Arc::ptr_eq)
    }
}

/// Whether the root Session needs the thinking tick, scanned once per turns vector rather than
/// once per frame.
pub(crate) type TickReprojectionMemo = Memo<SessionTurns, bool>;

fn tool_is_running(session: &Session, item_id: uuid::Uuid) -> bool {
    session.turns().iter().any(|turn| {
        matches!(&**turn,
            Turn::Assistant(assistant) if assistant.items().iter().any(|item| matches!(&**item,
                Item::Tool(tool) if tool.id() == item_id && tool.status() == ToolItemStatus::Running
            ))
        )
    })
}

pub(crate) fn status(outcome: Option<&RunOutcome>) -> &'static str {
    match outcome {
        None => "running",
        Some(RunOutcome::Completed { .. }) => "completed",
        Some(RunOutcome::Failed { .. }) => "failed · incomplete",
        Some(RunOutcome::Cancelled { .. }) => "canceled · incomplete",
        Some(RunOutcome::Interrupted { .. }) => "interrupted · incomplete",
    }
}

pub(crate) fn progress_chunks(
    progress: &crate::tool::context::ToolProgress,
) -> Vec<crate::agent::shell::ShellOutputChunk> {
    progress
        .data
        .as_ref()
        .and_then(|data| data.get("chunks"))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_else(|| {
            vec![crate::agent::shell::ShellOutputChunk::Stdout(
                progress.text.clone(),
            )]
        })
}

/// The fixed hash selects a theme slot, independent of process seed or launch order.
pub(crate) fn identity_color(name: &str, configured: Option<AgentColor>, theme: &UiTheme) -> Color {
    if let Some(color) = configured {
        return match color {
            AgentColor::Red => Color::Red,
            AgentColor::Blue => Color::Blue,
            AgentColor::Green => Color::Green,
            AgentColor::Yellow => Color::Yellow,
            AgentColor::Purple => Color::Magenta,
            AgentColor::Orange => Color::Rgb(255, 165, 0),
            AgentColor::Pink => Color::Rgb(255, 105, 180),
            AgentColor::Cyan => Color::Cyan,
        };
    }
    let palette = [
        theme.accent,
        theme.thinking_accent.fg.unwrap_or(theme.accent),
        theme.shell_accent.fg.unwrap_or(theme.accent),
        theme.search_accent.fg.unwrap_or(theme.accent),
        theme.read_accent.fg.unwrap_or(theme.accent),
        theme.edit_accent.fg.unwrap_or(theme.accent),
        theme.docs_accent.fg.unwrap_or(theme.accent),
        theme.permission_accent.fg.unwrap_or(theme.accent),
    ];
    let hash = name.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    palette[hash as usize % palette.len()]
}

pub(crate) fn badge(name: &str, color: Option<AgentColor>, theme: &UiTheme) -> Span<'static> {
    let background = identity_color(name, color, theme);
    let foreground = match background {
        Color::Blue | Color::Red | Color::Magenta => Color::White,
        Color::Rgb(r, g, b)
            if 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000 =>
        {
            Color::White
        }
        _ => Color::Black,
    };
    Span::styled(
        format!(
            " {} ",
            sanitize_terminal_text(name).replace(['\n', '\r', '\t'], " ")
        ),
        Style::default().fg(foreground).bg(background),
    )
}

pub(crate) fn header(
    name: &str,
    color: Option<AgentColor>,
    label: &str,
    outcome: Option<&RunOutcome>,
    theme: &UiTheme,
    tick: usize,
    width: u16,
) -> Line<'static> {
    header_for(
        name,
        color,
        label,
        outcome.map(OutcomeKind::from),
        theme,
        tick,
        width,
    )
}

/// Which way a child's run ended, without the response text, so props can carry and compare it
/// without cloning the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutcomeKind {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl From<&RunOutcome> for OutcomeKind {
    fn from(outcome: &RunOutcome) -> Self {
        match outcome {
            RunOutcome::Completed { .. } => Self::Completed,
            RunOutcome::Failed { .. } => Self::Failed,
            RunOutcome::Cancelled { .. } => Self::Cancelled,
            RunOutcome::Interrupted { .. } => Self::Interrupted,
        }
    }
}

/// [`header`] from an outcome kind.
pub(crate) fn header_for(
    name: &str,
    color: Option<AgentColor>,
    label: &str,
    outcome: Option<OutcomeKind>,
    theme: &UiTheme,
    tick: usize,
    width: u16,
) -> Line<'static> {
    let (dot, status) = match outcome {
        None => (
            Style::default()
                .fg(identity_color(name, color, theme))
                .add_modifier(if (tick / 2).is_multiple_of(2) {
                    Modifier::BOLD
                } else {
                    Modifier::DIM
                }),
            "",
        ),
        Some(OutcomeKind::Completed) => (theme.badge_ok, " · completed"),
        Some(OutcomeKind::Failed) => (theme.badge_bad, " · failed"),
        Some(OutcomeKind::Cancelled) => (theme.muted, " · canceled"),
        Some(OutcomeKind::Interrupted) => (theme.muted, " · interrupted"),
    };
    let width = if width == 0 {
        usize::MAX
    } else {
        usize::from(width)
    };
    let truncate = super::projection::truncate_to_display_width;
    let suffix_width = Span::raw(status).width();
    // Prefer the outcome over the badge and assignment when the terminal is narrow.
    if !status.is_empty() && width < 2 + suffix_width + 3 {
        let outcome = status.trim_start_matches(" · ");
        return if width >= 2 + outcome.len() {
            Line::from(vec![Span::styled("⏺ ", dot), Span::raw(outcome)])
        } else {
            Line::from(Span::styled(truncate(outcome, width), dot))
        };
    }
    if width < 4 {
        return Line::from(Span::styled(truncate("⏺ ", width), dot));
    }
    let mut name_badge = badge(name, color, theme);
    // Resolve the color before truncating, so automatic identity survives resizing.
    let name = sanitize_terminal_text(name).replace(['\n', '\r', '\t'], " ");
    let name_width = width.saturating_sub(4 + suffix_width);
    name_badge.content = format!(" {} ", truncate(&name, name_width)).into();
    let label_width = width.saturating_sub(2 + name_badge.width() + suffix_width);
    let label = format!(
        " {}",
        sanitize_terminal_text(label).replace(['\n', '\r', '\t'], " ")
    );
    Line::from(vec![
        Span::styled("⏺ ", dot),
        name_badge,
        Span::raw(format!("{}{}", truncate(&label, label_width), status)),
    ])
}

pub(crate) fn final_lines(
    attribution: &crate::agent::types::ResultAttribution,
    theme: &UiTheme,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = vec![header(
        &attribution.definition,
        attribution.color,
        &attribution.label,
        Some(&attribution.outcome),
        theme,
        0,
        width,
    )];
    let response = attribution.outcome.response();
    let text = match &attribution.outcome {
        RunOutcome::Failed { error, .. } => format!("Error: {error}\n{response}"),
        _ => response.to_string(),
    };
    let body = super::projection::split_and_wrap_lines(
        &text,
        if width == 0 {
            usize::MAX
        } else {
            usize::from(width.saturating_sub(4).max(1))
        },
    );
    lines.extend(
        body.into_iter()
            .filter(|line| !line.trim().is_empty())
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|line| Line::from(Span::styled(format!("    {line}"), theme.answer_text))),
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::AgentError;
    use crate::agent::types::{
        AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, ToolItem,
        TurnStatus,
    };
    use crate::ui::views::{AgentBlocksProps, AgentBlocksView, InspectorView};
    use std::sync::Arc;
    use tuirealm::event::{Key, KeyModifiers};

    fn timestamp() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn key_event(code: Key) -> tuirealm::event::KeyEvent {
        tuirealm::event::KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn key_event_with_modifiers(code: Key, modifiers: KeyModifiers) -> tuirealm::event::KeyEvent {
        tuirealm::event::KeyEvent { code, modifiers }
    }

    fn child_with_outcome(
        root: &Session,
        definition: &str,
        outcome: Option<RunOutcome>,
    ) -> Session {
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                root.id(),
                "spawn".into(),
                definition.into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                format!("{definition} label"),
            )
            .with_outcome(outcome),
        )
    }

    /// A clone of `session` with its delegation outcome replaced, keeping
    /// the same session id — the shape a later published version of the
    /// same child actually arrives in (never a fresh, differently-id'd
    /// `Session`).
    fn with_outcome(session: &Session, outcome: Option<RunOutcome>) -> Session {
        let metadata = session
            .delegation()
            .expect("session under test is always delegated")
            .clone()
            .with_outcome(outcome);
        Session::delegated_from(session.clone(), metadata)
    }

    fn assistant_turn_with_tool(item_id: uuid::Uuid, status: ToolItemStatus) -> Turn {
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            timestamp(),
            vec![Item::Tool(
                ToolItem::fixture("shell", "{}", status, None).with_id(item_id),
            )],
        ))
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<Vec<_>>()
            .join("")
    }

    /// The rows the agent blocks draw for the children `root` lists, within `height` rows.
    fn viewport_rows(
        views: &AgentViews,
        root: &Session,
        theme: &UiTheme,
        width: u16,
        height: u16,
    ) -> Vec<Line<'static>> {
        let mut view = AgentBlocksView::default();
        let props = AgentBlocksProps::new(
            root.live().children().clone(),
            &views.blocks_facts(0),
            width,
            theme,
        );
        view.desired_height(&props, height);
        view.lines(height)
    }

    fn viewport_text(views: &AgentViews, root: &Session, theme: &UiTheme) -> String {
        viewport_rows(views, root, theme, 80, 10)
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Plays the root: lists `child` in its live state as the Agent publishes it, then has the
    /// views read the listing. Reports whether the views changed.
    fn publish(views: &mut AgentViews, root: &mut Session, child: Session) -> bool {
        root.live_mut().put_child(child);
        views.sync(root.live().children())
    }

    // -- sync --------------------------------------------------

    #[test]
    fn sync_first_snapshot_updates_without_settling() {
        let mut root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        let change = publish(&mut views, &mut root, child);

        assert!(change);
    }

    #[test]
    fn sync_ignores_a_session_without_delegation_and_viewport_stays_renderable() {
        let mut views = AgentViews::default();
        let mut root = Session::new();
        let not_a_child = Session::new();

        let change = publish(&mut views, &mut root, not_a_child);

        assert!(!change);
        assert!(!views.has_children());
        assert!(viewport_rows(&views, &root, &UiTheme::default(), 80, 10).is_empty());
    }

    #[test]
    fn sync_settling_snapshot_moves_the_child_to_awaiting_delivery() {
        let mut root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, running.clone());

        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = publish(&mut views, &mut root, settled);

        assert!(change);
        assert!(
            viewport_text(&views, &root, &UiTheme::default()).contains("general"),
            "a settled-but-undelivered child must still show"
        );
    }

    #[test]
    fn sync_stale_snapshot_after_settlement_is_ignored() {
        let mut root = Session::new();
        let settled = child_with_outcome(
            &root,
            "general",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let stale = with_outcome(&settled, None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, settled);

        let change = publish(&mut views, &mut root, stale);

        assert!(!change);
    }

    #[test]
    fn sync_session_listed_under_another_id_is_ignored() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        let listed: imbl::Vector<_> = [(uuid::Uuid::new_v4(), child)].into_iter().collect();

        let change = views.sync(&listed);

        assert!(!change);
        assert!(!views.has_children());
    }

    fn progress_of(text: &str) -> crate::tool::context::ToolProgress {
        crate::tool::context::ToolProgress {
            text: text.into(),
            data: None,
        }
    }

    #[test]
    fn sync_tool_progress_for_a_running_tool_updates_without_settling() {
        let mut root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let mut child = child_with_outcome(&root, "general", None);
        child
            .turns_mut_for_test()
            .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
        let id = child.id();
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());

        child
            .live_mut()
            .set_tool_progress(item_id, progress_of("output"));
        let change = publish(&mut views, &mut root, child);

        assert!(change);
        let shown = running_tool_output(&views.children[&id].session);
        assert_eq!(shown.len(), 1);
        assert!(shown.contains_key(&item_id));
    }

    #[test]
    fn sync_tool_progress_for_a_tool_that_is_not_running_is_ignored() {
        let mut root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let mut child = child_with_outcome(&root, "general", None);
        child
            .live_mut()
            .set_tool_progress(item_id, progress_of("output"));
        let id = child.id();
        let mut views = AgentViews::default();

        publish(&mut views, &mut root, child);

        assert!(running_tool_output(&views.children[&id].session).is_empty());
    }

    #[test]
    fn sync_error_updates_without_settling() {
        let mut root = Session::new();
        let mut child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());

        child.live_mut().set_error(AgentError::Other("boom".into()));
        let change = publish(&mut views, &mut root, child);

        assert!(change);
        assert!(views.children[&id].outcome().is_none());
    }

    #[test]
    fn sync_with_no_children_listed_tracks_none() {
        // An error for a child the root never listed has nowhere to show: neither the picker nor
        // the inspector can reach a child with no known session.
        let mut views = AgentViews::default();

        let change = views.sync(&imbl::Vector::new());

        assert!(!change);
        assert!(!views.has_children());
        assert!(views.picker_items().is_empty());
    }

    #[test]
    fn sync_an_unchanged_listing_reports_no_change() {
        let mut root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        assert!(publish(&mut views, &mut root, child.clone()));

        assert!(!publish(&mut views, &mut root, child));
    }

    /// The rows of the inspector drawn at 80x24, or `None` if it is not open.
    fn inspector_rows(views: &AgentViews) -> Option<Vec<String>> {
        use ratatui::{Terminal, backend::TestBackend};
        let props = views.inspector_props(80, 0, &UiTheme::default())?;
        let mut inspector = InspectorView::default();
        inspector.apply_props(props);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| inspector.draw(0, frame.area(), frame))
            .unwrap();
        let buffer = terminal.backend().buffer();
        Some(
            (0..24)
                .map(|y| {
                    (0..80)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect(),
        )
    }

    fn open_inspector_error(views: &mut AgentViews, id: uuid::Uuid) -> Option<String> {
        views.open_inspector(id);
        let rows = inspector_rows(views)?;
        views.close_inspector();
        rows.into_iter().rfind(|row| !row.is_empty())
    }

    // -- delivery transitions -------------------------------------------

    #[test]
    fn delivery_advances_running_to_awaiting_delivery_to_delivered() {
        let mut root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        // Running: still executing, so it's visible in the live viewport.
        publish(&mut views, &mut root, running.clone());
        assert!(viewport_text(&views, &root, &UiTheme::default()).contains("general"));

        // Running -> settled but undelivered: the child's own snapshot settles,
        // but the root hasn't shown the result yet, so it stays visible.
        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = publish(&mut views, &mut root, settled.clone());
        assert!(change);
        assert!(
            viewport_text(&views, &root, &UiTheme::default()).contains("general"),
            "a settled-but-undelivered child must still show"
        );

        // Settled -> delivered: the root's own snapshot now
        // carries the `DelegatedResult` turn.
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);
        assert!(
            !viewport_text(&views, &root, &UiTheme::default()).contains("general"),
            "a delivered child must drop out of the live viewport"
        );

        // The child is still fully known: the picker keeps it, with its
        // settled status, even once delivered.
        let items = views.picker_items();
        assert_eq!(items.len(), 1);
        assert!(items[0].description.contains("completed"));
    }

    #[test]
    fn delivery_never_regresses_on_a_repeated_delivered_snapshot() {
        let mut root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, running.clone());
        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        publish(&mut views, &mut root, settled.clone());
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);
        assert!(!viewport_text(&views, &root, &UiTheme::default()).contains("general"));

        // A later version of the same settled child must not move it back to
        // undelivered (and so back into the live viewport).
        let mut resent = settled;
        resent
            .live_mut()
            .set_error(AgentError::Other("later".into()));
        let change = publish(&mut views, &mut root, resent);
        assert!(change);
        assert!(
            !viewport_text(&views, &root, &UiTheme::default()).contains("general"),
            "a delivered child must not reappear on a repeated settled snapshot"
        );
    }

    #[test]
    fn delivery_can_jump_straight_to_delivered_on_a_root_first_race() {
        // The root's published Session can, in principle, already show
        // the `DelegatedResult` turn before that child's own settling
        // version is processed. Delivery must still be recorded,
        // and stay recorded.
        let mut root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, running.clone());
        assert!(viewport_text(&views, &root, &UiTheme::default()).contains("general"));

        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);

        assert!(!viewport_text(&views, &root, &UiTheme::default()).contains("general"));
    }

    // -- inspect_key ----------------------------------------------------

    #[test]
    fn inspect_key_without_an_open_inspector_is_none() {
        let mut views = AgentViews::default();

        assert_eq!(views.inspect_key(key_event(Key::Esc)), InspectAction::None);
    }

    #[test]
    fn inspect_key_esc_closes_the_inspector() {
        let mut views = AgentViews::default();
        views.open_inspector(uuid::Uuid::new_v4());

        let action = views.inspect_key(key_event(Key::Esc));

        assert_eq!(action, InspectAction::Close);
        assert!(!views.is_inspecting());
    }

    #[test]
    fn inspect_key_ctrl_c_requests_cancel_without_closing() {
        let mut views = AgentViews::default();
        let id = uuid::Uuid::new_v4();
        views.open_inspector(id);

        let action = views.inspect_key(key_event_with_modifiers(
            Key::Char('c'),
            KeyModifiers::CONTROL,
        ));

        assert_eq!(action, InspectAction::Cancel(id));
        assert!(views.is_inspecting());
    }

    #[test]
    fn inspect_key_scroll_keys_leave_the_inspector_open_and_need_no_action() {
        let mut views = AgentViews::default();
        views.open_inspector(uuid::Uuid::new_v4());

        for key in [
            Key::Up,
            Key::Down,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
        ] {
            assert_eq!(views.inspect_key(key_event(key)), InspectAction::None);
            assert!(views.is_inspecting());
        }
    }

    #[test]
    fn inspect_key_right_cycles_to_the_next_sibling_by_launch_order() {
        let mut root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, first.clone());
        publish(&mut views, &mut root, second.clone());
        views.open_inspector(first.id());

        let action = views.inspect_key(key_event(Key::Right));

        assert_eq!(action, InspectAction::None);
        let rows = inspector_rows(&views).expect("inspector is open");
        assert!(rows[0].contains("second-agent"));
    }

    // -- inspector rows --------------------------------------------------

    #[test]
    fn inspector_rows_is_none_when_nothing_is_open() {
        let views = AgentViews::default();

        assert!(inspector_rows(&views).is_none());
    }

    #[test]
    fn inspector_rows_surfaces_a_stored_error_for_a_known_child() {
        let mut root = Session::new();
        let mut child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());
        child.live_mut().set_error(AgentError::Other("boom".into()));
        publish(&mut views, &mut root, child);

        let error_line = open_inspector_error(&mut views, id);

        assert!(
            error_line.is_some_and(|line| line.contains("boom")),
            "a known child's error should surface in its inspector frame"
        );
    }

    // -- picker_items -----------------------------------------------------

    #[test]
    fn picker_items_orders_by_launch_and_reports_hidden_visible_status() {
        let mut root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        // Apply out of launch order to prove `picker_items` sorts by
        // assignment order rather than by insertion/iteration order.
        publish(&mut views, &mut root, second.clone());
        publish(&mut views, &mut root, first.clone());

        let items = views.picker_items();

        assert_eq!(
            items
                .iter()
                .map(|item| item.value.clone())
                .collect::<Vec<_>>(),
            vec![second.id().to_string(), first.id().to_string()],
        );
        assert!(items[0].description.contains("visible"));

        assert!(views.toggle_hidden(second.id()));
        let items = views.picker_items();
        assert!(items[0].description.contains("hidden"));
    }

    #[test]
    fn picker_items_report_outcome_status_once_settled() {
        let mut root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());
        let settled = with_outcome(
            &child,
            Some(RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: "partial".into(),
            }),
        );
        publish(&mut views, &mut root, settled);

        let items = views.picker_items();

        assert_eq!(items.len(), 1);
        assert!(items[0].description.contains("failed"));
        assert!(!items[0].description.contains("Space toggle"));
    }

    // -- launch order -------------------------------------------------------

    #[test]
    fn launch_seq_reflects_insertion_order_and_stays_stable_across_updates() {
        let mut root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, first.clone());
        publish(&mut views, &mut root, second.clone());

        // Re-applying a snapshot for `first` (already tracked) must not
        // reassign its launch order to a later sequence number.
        publish(&mut views, &mut root, first.clone());

        let items = views.picker_items();
        assert_eq!(
            items
                .iter()
                .map(|item| item.value.clone())
                .collect::<Vec<_>>(),
            vec![first.id().to_string(), second.id().to_string()],
        );
    }

    // -- render cache -------------------------------------------------------

    #[test]
    fn render_cache_is_invalidated_by_a_new_session_version_and_by_tool_progress() {
        let mut root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let mut child = child_with_outcome(&root, "general", None);
        child
            .turns_mut_for_test()
            .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
        let id = child.id();
        let theme = UiTheme::default();
        let mut views = AgentViews::default();
        let mut blocks = AgentBlocksView::default();
        let mut draw = |views: &AgentViews, root: &Session, tick: usize| {
            let props = AgentBlocksProps::new(
                root.live().children().clone(),
                &views.blocks_facts(tick),
                80,
                &theme,
            );
            blocks.desired_height(&props, 10);
            blocks.rendered_for_test(id).expect("child rendered")
        };
        publish(&mut views, &mut root, child.clone());
        let first = draw(&views, &root, 0);

        // The same Session and an idle tick reuse the render.
        publish(&mut views, &mut root, child.clone());
        assert!(Arc::ptr_eq(&first, &draw(&views, &root, 3)));

        // New tool progress in the child's Session invalidates it.
        child
            .live_mut()
            .set_tool_progress(item_id, progress_of("output"));
        publish(&mut views, &mut root, child.clone());
        let second = draw(&views, &root, 0);
        assert!(
            !Arc::ptr_eq(&first, &second),
            "a new ToolProgress must invalidate the cached render"
        );

        child
            .live_mut()
            .set_error(AgentError::Other("changed".into()));
        publish(&mut views, &mut root, child);
        assert!(
            !Arc::ptr_eq(&second, &draw(&views, &root, 0)),
            "a new Session version must invalidate the cached render"
        );
    }

    // -- viewport rows -----------------------------------------------------

    #[test]
    fn viewport_rows_is_empty_for_zero_width_or_height() {
        let views = AgentViews::default();
        let root = Session::new();
        let theme = UiTheme::default();

        assert!(viewport_rows(&views, &root, &theme, 0, 10).is_empty());
        assert!(viewport_rows(&views, &root, &theme, 80, 0).is_empty());
    }

    #[test]
    fn viewport_rows_orders_running_children_by_launch_and_skips_hidden() {
        let mut root = Session::new();
        let theme = UiTheme::default();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let hidden = child_with_outcome(&root, "hidden-agent", None);
        let mut views = AgentViews::default();
        // `second` is applied first, so it launches first and must render first.
        publish(&mut views, &mut root, second.clone());
        publish(&mut views, &mut root, first.clone());
        publish(&mut views, &mut root, hidden.clone());
        assert!(views.toggle_hidden(hidden.id()));

        let text = viewport_text(&views, &root, &theme);

        assert!(
            !text.contains("hidden-agent"),
            "hidden child must not render:\n{text}"
        );
        let second_pos = text.find("second-agent").expect("second agent present");
        let first_pos = text.find("first-agent").expect("first agent present");
        assert!(
            second_pos < first_pos,
            "children must render in launch order:\n{text}"
        );
    }

    #[test]
    fn record_delivered_results_lets_a_settled_childs_result_drop_from_the_viewport() {
        let mut root = Session::new();
        let theme = UiTheme::default();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());
        let settled = with_outcome(
            &child,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = publish(&mut views, &mut root, settled.clone());
        assert!(change);

        let before = viewport_text(&views, &root, &theme);
        assert!(
            before.contains("general"),
            "freshly settled child should still show until delivered:\n{before}"
        );

        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);

        let after = viewport_text(&views, &root, &theme);
        assert!(
            !after.contains("general"),
            "delivered child must drop out once reconciled:\n{after}"
        );
    }

    #[test]
    fn a_child_first_seen_already_settled_is_never_shown_as_undelivered() {
        let mut root = Session::new();
        let settled = child_with_outcome(
            &root,
            "general",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut views = AgentViews::default();

        assert!(publish(&mut views, &mut root, settled.clone()));

        let text = viewport_text(&views, &root, &UiTheme::default());
        assert!(
            !text.contains("general"),
            "a first-seen-settled child has no running or awaiting-delivery block:\n{text}"
        );
        let items = views.picker_items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, settled.id().to_string());
    }

    #[test]
    fn inspector_props_ignore_the_tick_for_a_settled_child_and_keep_it_for_a_running_one() {
        let mut root = Session::new();
        let theme = UiTheme::default();
        let running = child_with_outcome(&root, "general", None);
        let settled = child_with_outcome(
            &root,
            "done-agent",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, running.clone());
        publish(&mut views, &mut root, settled.clone());

        views.open_inspector(settled.id());
        let at_0 = views.inspector_props(80, 0, &theme).unwrap();
        let at_2 = views.inspector_props(80, 2, &theme).unwrap();
        assert!(at_0.same(&at_2), "idle ticks must not change settled props");

        views.open_inspector(running.id());
        let at_0 = views.inspector_props(80, 0, &theme).unwrap();
        let at_2 = views.inspector_props(80, 2, &theme).unwrap();
        assert!(!at_0.same(&at_2), "a running child's title pulses");
    }

    // -- other state ------------------------------------------------------

    #[test]
    fn clear_resets_child_state_and_reports_whether_the_inspector_was_open() {
        let mut root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, child.clone());
        views.open_inspector(child.id());

        assert!(views.clear());

        assert!(!views.is_inspecting());
        assert!(!views.has_children());
        assert!(views.picker_items().is_empty());
    }

    #[test]
    fn clear_reports_false_when_no_inspector_was_open() {
        let mut views = AgentViews::default();

        assert!(!views.clear());
    }

    #[test]
    fn clear_resets_launch_order_for_the_next_session() {
        let mut root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, first);
        views.clear();

        // A fresh root lists no children of the old one.
        let mut root = Session::new();
        let after_clear = child_with_outcome(&root, "after-clear", None);
        publish(&mut views, &mut root, after_clear.clone());

        assert_eq!(
            views.children.get(&after_clear.id()).unwrap().launch_seq,
            0,
            "the first child of a fresh session should start launch order at zero again"
        );
    }

    #[test]
    fn toggle_hidden_only_affects_a_still_running_child() {
        let mut root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let settled = child_with_outcome(
            &root,
            "done",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut views = AgentViews::default();
        publish(&mut views, &mut root, running.clone());
        publish(&mut views, &mut root, settled.clone());

        assert!(views.toggle_hidden(running.id()));
        assert!(!views.toggle_hidden(settled.id()));
        assert!(!views.toggle_hidden(uuid::Uuid::new_v4()));
    }

    #[test]
    fn session_label_reads_the_current_delegation_label() {
        let mut root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        assert_eq!(views.session_label(child.id()), None);

        publish(&mut views, &mut root, child.clone());

        assert_eq!(views.session_label(child.id()), Some("general label"));
    }

    fn reasoning_turn(status: ReasoningItemStatus) -> Turn {
        Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            timestamp(),
            vec![Item::Reasoning(crate::agent::types::ReasoningItem::new(
                "checking", status,
            ))],
        ))
    }

    /// Asks the memo for `session`, counting the scans it runs.
    fn needs_tick(memo: &mut TickReprojectionMemo, session: &Session, scans: &mut usize) -> bool {
        *memo.get(SessionTurns::of(session), |turns| {
            *scans += 1;
            turns.need_tick_reprojection()
        })
    }

    #[test]
    fn tick_reprojection_is_scanned_once_per_turns_vector() {
        let mut memo = TickReprojectionMemo::default();
        let mut scans = 0;
        let mut session = Session::default();
        for _ in 0..12 {
            session
                .turns_mut_for_test()
                .push(reasoning_turn(ReasoningItemStatus::Completed));
        }

        assert!(!needs_tick(&mut memo, &session, &mut scans));
        // Frames over the same turns, including a clone of the Session, reuse the decision.
        for _ in 0..5 {
            assert!(!needs_tick(&mut memo, &session.clone(), &mut scans));
        }
        assert_eq!(scans, 1, "unchanged turns are not rescanned");

        // The last turn's reasoning starts running: same length, a new turn pointer.
        session.turns_mut_for_test().pop();
        session
            .turns_mut_for_test()
            .push(reasoning_turn(ReasoningItemStatus::Running));
        assert!(needs_tick(&mut memo, &session, &mut scans));
        assert_eq!(scans, 2, "a changed turn is rescanned");
        assert!(needs_tick(&mut memo, &session, &mut scans));
        assert_eq!(scans, 2);

        // An equal but separately built turns vector is not `Same`, so it is rescanned too.
        let mut rebuilt = Session::default();
        for turn in session.turns().iter() {
            rebuilt.turns_mut_for_test().push((**turn).clone());
        }
        assert!(needs_tick(&mut memo, &rebuilt, &mut scans));
        assert_eq!(scans, 3);
    }
}
