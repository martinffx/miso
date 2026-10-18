//! Everything the UI knows about running and recently-finished child
//! (delegated) sessions: their rendered content, tool progress, errors,
//! visibility, launch order, and the "drill into one agent" inspector.
//!
//! This module owns the *state* ([`AgentViews`]) and the pure decisions
//! derived from it: [`AgentViews::apply_child`] folds an owned agent event
//! into that state and reports what changed; [`AgentViews::inspect_key`]
//! turns a keypress into an [`InspectAction`] without sending anything;
//! [`AgentViews::inspector_frame`] and [`AgentViews::viewport_lines`] compute
//! what to draw. `Model` (`model.rs`) keeps every side effect that follows:
//! moving focus, sending commands, refreshing the agent picker, and
//! requesting a redraw.
//!
//! Every child known to the UI lives in a single `HashMap<Uuid, ChildView>`
//! ([`AgentViews::children`]), replacing what used to be six parallel
//! `HashMap`/`HashSet` fields. Each [`ChildView`] carries a [`ChildPhase`]
//! that replaces the old `pending_agent_results` set and the per-frame scan
//! of the root session's turns that used to decide whether a settled
//! child's result had already landed there: the phase now advances through
//! explicit transitions in [`AgentViews::apply_child`] and
//! [`AgentViews::record_delivered_results`] instead of being recomputed on
//! every render.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::slash::PickerItem;
use super::text::sanitize_terminal_text;
use crate::agent::protocol::AgentEvent;
use crate::agent::types::{
    AgentColor, Item, RunOutcome, Session, SessionKind, ToolItemStatus, Turn,
};
use crate::ui::theme::UiTheme;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Debug)]
struct Inspector {
    session_id: uuid::Uuid,
    scroll: usize,
}

/// One child's rendered transcript, reused across the several calls per
/// frame that need only its tail; invalidated explicitly wherever that
/// child's session or progress actually changes, rather than compared for
/// staleness on every read.
#[derive(Debug)]
struct ChildRenderCache {
    width: u16,
    thinking_tick: usize,
    lines: Arc<Vec<Line<'static>>>,
}

/// Where a child sits in the run-then-deliver lifecycle. Replaces the old
/// `pending_agent_results` set *and* the per-frame scan of the root
/// session's turns for a matching `Turn::DelegatedResult`.
///
/// Transitions only ever move forward:
/// - `Running` → `AwaitingDelivery`: that child's own `SessionSnapshot`
///   first shows its delegation outcome set, in [`AgentViews::apply_child`].
/// - `AwaitingDelivery` → `Delivered`: the *root's* own `SessionSnapshot` is
///   applied and its turns now contain a `Turn::DelegatedResult` for that
///   child, in [`AgentViews::record_delivered_results`]. On the rare race
///   where the root's turn is observed before the child's own settling
///   snapshot, a child can jump straight from `Running` to `Delivered` —
///   still only ever forward, never skipping back.
///
/// A `Delivered` child is still fully known (it stays in the picker and can
/// still be inspected); it just drops out of the live viewport — see
/// [`AgentViews::viewport_lines`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildPhase {
    Running,
    AwaitingDelivery,
    Delivered,
}

/// Everything tracked for one child (delegated) session, keyed by its
/// session id in [`AgentViews::children`].
#[derive(Debug)]
struct ChildView {
    session: Session,
    progress: HashMap<uuid::Uuid, crate::tool::context::ToolProgress>,
    /// Set by an `AgentEvent::Error` for this child; cleared on the next
    /// `SessionSnapshot`. An error that arrives for a child with no
    /// `ChildView` yet (no snapshot has ever been seen for it) is dropped
    /// in `apply_child` instead of creating a placeholder entry for it — it
    /// could never be surfaced anyway, since both the picker and the
    /// inspector key off a known session.
    error: Option<String>,
    /// Assigned once, the first time this child is seen, so agents display
    /// in launch order rather than by their (effectively random) UUID.
    launch_seq: u64,
    hidden: bool,
    phase: ChildPhase,
    /// The outcome the root recorded in its `DelegatedResult` attribution for
    /// this child. Takes precedence over the outcome in the child's own
    /// snapshot (see [`ChildView::outcome`]) so the view's cached `session` is
    /// never rewritten.
    delivered_outcome: Option<RunOutcome>,
    // RefCell: `viewport_lines` is called from both `&mut self`
    // (`Model::view`) and `&self` (`Model::todo_layout_metrics`, itself
    // called from both `&self` and `&mut self` paths) contexts; a cache
    // write must work from either.
    render_cache: RefCell<Option<ChildRenderCache>>,
    /// Turns of this child already projected, replayed while their `Arc` is unchanged.
    turn_cache: RefCell<super::projection::TurnRenderCache>,
}

impl ChildView {
    /// The outcome to display: the root's delivered attribution if recorded,
    /// otherwise whatever the child's own latest snapshot shows.
    fn outcome(&self) -> Option<&RunOutcome> {
        self.delivered_outcome
            .as_ref()
            .or_else(|| self.session.delegation().and_then(|d| d.outcome()))
    }
}

/// What changed as a result of [`AgentViews::apply_child`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildChange {
    /// The event didn't apply: a stale snapshot the current session has
    /// already moved past, a `ToolProgress` for a tool that isn't running
    /// any more, an `Error` for a child with no known session yet, or an
    /// event type this module doesn't track.
    Ignored,
    /// The child's rendered state changed.
    Updated,
}

/// What a keypress should do while the inspector is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectAction {
    /// Handled internally (scrolled, switched to a sibling), or there was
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
        self.next_launch_seq = 0;
        was_inspecting
    }

    /// Folds an agent event owned by `owner` (a child session id) into that
    /// child's state. See [`ChildChange`].
    pub(super) fn apply_child(&mut self, owner: uuid::Uuid, event: AgentEvent) -> ChildChange {
        match event {
            AgentEvent::SessionSnapshot(session) if session.id() == owner => {
                // A child view only ever holds a delegated session: a snapshot
                // without delegation metadata isn't a child's, so it's dropped
                // here rather than trusted (and re-checked) by every reader.
                if session.delegation().is_none() {
                    return ChildChange::Ignored;
                }
                let existing = self.children.get(&owner);
                let stale = existing.is_some_and(|view| view.outcome().is_some())
                    && session.delegation().is_some_and(|d| !d.is_settled());
                if stale {
                    return ChildChange::Ignored;
                }
                let settled = session.delegation().is_some_and(|d| d.is_settled());
                let mut progress = existing
                    .map(|view| view.progress.clone())
                    .unwrap_or_default();
                progress.retain(|item, _| tool_is_running(&session, *item));
                let launch_seq = existing.map_or_else(
                    || {
                        let sequence = self.next_launch_seq;
                        self.next_launch_seq += 1;
                        sequence
                    },
                    |view| view.launch_seq,
                );
                let hidden = existing.is_some_and(|view| view.hidden);
                // A child never regresses in phase. A brand-new child whose
                // very first snapshot already carries an outcome (no prior
                // `Running` observation) is treated the same as production
                // always has: it was never marked pending, so it never
                // shows in the live viewport — the `Delivered` phase, which
                // also isn't shown there, reproduces that exactly.
                let phase = match existing.map(|view| view.phase) {
                    Some(ChildPhase::Running) if settled => ChildPhase::AwaitingDelivery,
                    Some(phase) => phase,
                    None if settled => ChildPhase::Delivered,
                    None => ChildPhase::Running,
                };
                self.children.insert(
                    owner,
                    ChildView {
                        session,
                        progress,
                        error: None,
                        launch_seq,
                        hidden,
                        phase,
                        delivered_outcome: None,
                        render_cache: RefCell::new(None),
                        turn_cache: RefCell::default(),
                    },
                );
                ChildChange::Updated
            }
            AgentEvent::ToolProgress {
                tool_item_id,
                progress,
            } => match self.children.get_mut(&owner) {
                Some(view) if tool_is_running(&view.session, tool_item_id) => {
                    view.progress.insert(tool_item_id, progress);
                    *view.render_cache.get_mut() = None;
                    ChildChange::Updated
                }
                _ => ChildChange::Ignored,
            },
            AgentEvent::Error(error) => match self.children.get_mut(&owner) {
                Some(view) => {
                    view.error = Some(error.to_string());
                    ChildChange::Updated
                }
                None => ChildChange::Ignored,
            },
            _ => ChildChange::Ignored,
        }
    }

    /// Reconciles child state against a durable `DelegatedResult` turn on
    /// the root session: advances that child to [`ChildPhase::Delivered`]
    /// (see its doc comment for the possible starting phases), and keeps
    /// the child's own outcome even if a later root compaction removes the
    /// turn.
    pub(super) fn record_delivered_results(&mut self, root: &Session) {
        for turn in root.turns() {
            if let Turn::DelegatedResult(delegated) = &**turn {
                let result = delegated.attribution();
                if let Some(view) = self.children.get_mut(&result.child_session_id) {
                    view.phase = ChildPhase::Delivered;
                    view.delivered_outcome = Some(result.outcome.clone());
                }
            }
        }
    }

    /// Every child's latest snapshot, in launch order.
    pub(super) fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.in_launch_order().into_iter().map(|view| &view.session)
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
        if can_toggle {
            view.hidden = !view.hidden;
        }
        can_toggle
    }

    pub(super) fn is_inspecting(&self) -> bool {
        self.inspector.is_some()
    }

    pub(super) fn open_inspector(&mut self, session_id: uuid::Uuid) {
        self.inspector = Some(Inspector {
            session_id,
            scroll: 0,
        });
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
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End => {
                if let Some(view) = self.inspector.as_mut() {
                    match key.code {
                        Key::Up => view.scroll = view.scroll.saturating_sub(1),
                        Key::Down => view.scroll = view.scroll.saturating_add(1),
                        Key::PageUp => view.scroll = view.scroll.saturating_sub(10),
                        Key::PageDown => view.scroll = view.scroll.saturating_add(10),
                        Key::Home => view.scroll = 0,
                        Key::End => view.scroll = usize::MAX,
                        _ => unreachable!(),
                    }
                }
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
                        view.scroll = 0;
                    }
                }
            }
            _ => {}
        }
        InspectAction::None
    }

    /// The inspector's title and (already scrolled/clamped) body lines for a
    /// `width`x`height` frame, or `None` if the inspector isn't open.
    /// `Model` draws the result; this only computes it.
    pub(super) fn inspector_frame(
        &mut self,
        width: u16,
        height: u16,
        theme: &UiTheme,
        tick: usize,
    ) -> Option<(Line<'static>, Vec<Line<'static>>)> {
        let session_id = self.inspector.as_ref()?.session_id;
        let child = self.children.get(&session_id);
        let progress: HashMap<uuid::Uuid, Vec<crate::agent::shell::ShellOutputChunk>> = child
            .map(|view| &view.progress)
            .into_iter()
            .flatten()
            .map(|(id, progress)| (*id, progress_chunks(progress)))
            .collect();
        let mut lines = child
            .map(|view| {
                super::projection::render_session_cached(
                    &view.session,
                    theme,
                    width,
                    tick,
                    &progress,
                    true,
                    &mut view.turn_cache.borrow_mut(),
                )
                .lines
            })
            .unwrap_or_default();
        if let Some(error) = child.and_then(|view| view.error.as_deref()) {
            lines.push(Line::from(sanitize_terminal_text(error)));
        }
        let title = child
            .and_then(|view| Some((view, view.session.delegation()?)))
            .map(|(view, d)| {
                header(
                    &d.definition,
                    d.color,
                    &d.label,
                    view.outcome(),
                    theme,
                    tick,
                    width,
                )
            })
            .unwrap_or_else(|| Line::from("Agent"));
        let body_height = height.saturating_sub(2);
        let inspector = self.inspector.as_mut()?;
        inspector.scroll = inspector
            .scroll
            .min(lines.len().saturating_sub(usize::from(body_height)));
        let body: Vec<_> = lines
            .into_iter()
            .skip(inspector.scroll)
            .take(usize::from(body_height))
            .collect();
        Some((title, body))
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
                        if view.hidden { "hidden" } else { "visible" }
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

    /// The rendered child-agent viewport: headers and a few tail lines per
    /// child still in [`ChildPhase::Running`] or
    /// [`ChildPhase::AwaitingDelivery`], ordered by launch, within a
    /// `width`x`height` budget. A `Delivered` child (its result has already
    /// landed in the root session's turns) is left to the transcript and no
    /// longer rendered here.
    pub(super) fn viewport_lines(
        &self,
        theme: &UiTheme,
        tick: usize,
        width: u16,
        height: u16,
    ) -> Vec<Line<'static>> {
        if height == 0 || width == 0 {
            return Vec::new();
        }
        let children: Vec<_> = self
            .in_launch_order()
            .into_iter()
            .filter(|view| {
                matches!(
                    view.phase,
                    ChildPhase::Running | ChildPhase::AwaitingDelivery
                ) && !view.hidden
            })
            .collect();
        let count = children.len();
        let max_height = usize::from(height);
        let visible = if count > max_height {
            max_height.saturating_sub(1)
        } else {
            count
        };
        let overflow = usize::from(visible < count);
        let tail_budget = max_height.saturating_sub(visible + overflow);
        let mut blocks = Vec::new();
        for view in children.into_iter().take(visible) {
            let session = &view.session;
            // `apply_child` only admits delegated sessions, so this always matches.
            let SessionKind::Delegated(d) = session.kind() else {
                continue;
            };
            let progress = view
                .progress
                .iter()
                .map(|(id, progress)| (*id, progress_chunks(progress)))
                .collect();
            let content: Vec<Line<'static>> = if let Some(outcome) = view.outcome() {
                super::projection::split_and_wrap_lines(
                    outcome.response(),
                    usize::from(width.saturating_sub(4).max(1)),
                )
                .into_iter()
                .map(Line::from)
                .collect()
            } else {
                let render_width = width.saturating_sub(4).max(1);
                let child_tick = if super::model::session_needs_tick_reprojection(session) {
                    tick
                } else {
                    0
                };
                let cached = view
                    .render_cache
                    .borrow()
                    .as_ref()
                    .filter(|cache| {
                        cache.width == render_width && cache.thinking_tick == child_tick
                    })
                    .map(|cache| Arc::clone(&cache.lines));
                let lines = match cached {
                    Some(lines) => lines,
                    None => {
                        let rendered = Arc::new(
                            super::projection::render_session_cached(
                                session,
                                theme,
                                render_width,
                                child_tick,
                                &progress,
                                false,
                                &mut view.turn_cache.borrow_mut(),
                            )
                            .lines,
                        );
                        *view.render_cache.borrow_mut() = Some(ChildRenderCache {
                            width: render_width,
                            thinking_tick: child_tick,
                            lines: Arc::clone(&rendered),
                        });
                        rendered
                    }
                };
                lines.as_ref().clone()
            };
            let tail: Vec<_> = content
                .into_iter()
                .filter(|line| !line.to_string().trim().is_empty())
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            blocks.push((
                header(
                    &d.definition,
                    d.color,
                    &d.label,
                    view.outcome(),
                    theme,
                    tick,
                    width,
                ),
                tail,
            ));
        }
        // Distribute the scarce tail rows evenly, with stable ordering for the remainder.
        let mut allocation = vec![0; blocks.len()];
        let mut remaining = tail_budget;
        for level in 0..3 {
            for (index, (_, tail)) in blocks.iter().enumerate() {
                if remaining > 0 && tail.len() > level {
                    allocation[index] += 1;
                    remaining -= 1;
                }
            }
        }
        let mut lines = Vec::new();
        for ((header, tail), allocated) in blocks.into_iter().zip(allocation) {
            lines.push(header);
            let skip = tail.len().saturating_sub(allocated);
            lines.extend(tail.into_iter().skip(skip).map(|mut line| {
                line.spans.insert(0, Span::raw("    "));
                line
            }));
        }
        if overflow > 0 {
            lines.push(Line::from(Span::styled(
                format!("+{} more agents", count - visible),
                theme.muted,
            )));
        }
        lines
    }
}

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
        Some(RunOutcome::Completed { .. }) => (theme.badge_ok, " · completed"),
        Some(RunOutcome::Failed { .. }) => (theme.badge_bad, " · failed"),
        Some(RunOutcome::Cancelled { .. }) => (theme.muted, " · canceled"),
        Some(RunOutcome::Interrupted { .. }) => (theme.muted, " · interrupted"),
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
    /// the same session id — the shape a later `SessionSnapshot` for the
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

    fn viewport_text(views: &AgentViews, theme: &UiTheme) -> String {
        views
            .viewport_lines(theme, 0, 80, 10)
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    // -- apply_child --------------------------------------------------

    #[test]
    fn apply_child_first_snapshot_updates_without_settling() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        let change = views.apply_child(child.id(), AgentEvent::SessionSnapshot(child));

        assert_eq!(change, ChildChange::Updated);
    }

    #[test]
    fn apply_child_ignores_a_snapshot_without_delegation_and_viewport_stays_renderable() {
        let mut views = AgentViews::default();
        let not_a_child = Session::new();

        let change = views.apply_child(not_a_child.id(), AgentEvent::SessionSnapshot(not_a_child));

        assert_eq!(change, ChildChange::Ignored);
        assert!(!views.has_children());
        assert!(
            views
                .viewport_lines(&UiTheme::default(), 0, 80, 10)
                .is_empty()
        );
    }

    #[test]
    fn apply_child_settling_snapshot_moves_the_child_to_awaiting_delivery() {
        let root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let id = running.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(running.clone()));

        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = views.apply_child(id, AgentEvent::SessionSnapshot(settled));

        assert_eq!(change, ChildChange::Updated);
        assert!(
            viewport_text(&views, &UiTheme::default()).contains("general"),
            "a settled-but-undelivered child must still show"
        );
    }

    #[test]
    fn apply_child_stale_snapshot_after_settlement_is_ignored() {
        let root = Session::new();
        let settled = child_with_outcome(
            &root,
            "general",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let id = settled.id();
        let stale = with_outcome(&settled, None);
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(settled));

        let change = views.apply_child(id, AgentEvent::SessionSnapshot(stale));

        assert_eq!(change, ChildChange::Ignored);
    }

    #[test]
    fn apply_child_snapshot_with_mismatched_session_id_is_ignored() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        let change = views.apply_child(uuid::Uuid::new_v4(), AgentEvent::SessionSnapshot(child));

        assert_eq!(change, ChildChange::Ignored);
    }

    #[test]
    fn apply_child_tool_progress_for_a_running_tool_updates_without_settling() {
        let root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let mut child = child_with_outcome(&root, "general", None);
        child
            .turns_mut_for_test()
            .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child));

        let change = views.apply_child(
            id,
            AgentEvent::ToolProgress {
                tool_item_id: item_id,
                progress: crate::tool::context::ToolProgress {
                    text: "output".into(),
                    data: None,
                },
            },
        );

        assert_eq!(change, ChildChange::Updated);
    }

    #[test]
    fn apply_child_tool_progress_for_a_tool_that_is_not_running_is_ignored() {
        let root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child));

        let change = views.apply_child(
            id,
            AgentEvent::ToolProgress {
                tool_item_id: item_id,
                progress: crate::tool::context::ToolProgress {
                    text: "output".into(),
                    data: None,
                },
            },
        );

        assert_eq!(change, ChildChange::Ignored);
    }

    #[test]
    fn apply_child_error_updates_without_settling() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child));

        let change = views.apply_child(id, AgentEvent::Error(AgentError::Other("boom".into())));

        assert_eq!(change, ChildChange::Updated);
    }

    #[test]
    fn apply_child_error_before_any_snapshot_is_dropped() {
        // Accepted behavior (miso-0ff.11 / epic plan T3+T4): an error that
        // arrives for a child the UI has never seen a `SessionSnapshot`
        // for is dropped rather than stored. It was already undisplayable
        // in production (neither the picker nor the inspector can reach a
        // child with no known session), so this makes that a real,
        // asserted decision instead of an incidental gap.
        let mut views = AgentViews::default();
        let id = uuid::Uuid::new_v4();

        let change = views.apply_child(id, AgentEvent::Error(AgentError::Other("boom".into())));

        assert_eq!(change, ChildChange::Ignored);
        assert!(!views.has_children());
        assert!(views.picker_items().is_empty());
    }

    #[test]
    fn apply_child_ignores_unrelated_event_types() {
        let mut views = AgentViews::default();

        let change =
            views.apply_child(uuid::Uuid::new_v4(), AgentEvent::ModeChanged("plan".into()));

        assert_eq!(change, ChildChange::Ignored);
    }

    // -- ChildPhase transitions -------------------------------------------

    fn open_inspector_error(views: &mut AgentViews, id: uuid::Uuid) -> Option<String> {
        views.open_inspector(id);
        let (_, body) = views.inspector_frame(80, 24, &UiTheme::default(), 0)?;
        views.close_inspector();
        body.last().map(line_text)
    }

    #[test]
    fn child_phase_advances_running_to_awaiting_delivery_to_delivered() {
        let root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let id = running.id();
        let mut views = AgentViews::default();

        // Running: still executing, so it's visible in the live viewport.
        views.apply_child(id, AgentEvent::SessionSnapshot(running.clone()));
        assert!(viewport_text(&views, &UiTheme::default()).contains("general"));

        // Running -> AwaitingDelivery: the child's own snapshot settles,
        // but the root hasn't shown the result yet, so it stays visible.
        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = views.apply_child(id, AgentEvent::SessionSnapshot(settled.clone()));
        assert_eq!(change, ChildChange::Updated);
        assert!(
            viewport_text(&views, &UiTheme::default()).contains("general"),
            "a settled-but-undelivered child must still show"
        );

        // AwaitingDelivery -> Delivered: the root's own snapshot now
        // carries the `DelegatedResult` turn.
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);
        assert!(
            !viewport_text(&views, &UiTheme::default()).contains("general"),
            "a delivered child must drop out of the live viewport"
        );

        // The child is still fully known: the picker keeps it, with its
        // settled status, even once delivered.
        let items = views.picker_items();
        assert_eq!(items.len(), 1);
        assert!(items[0].description.contains("completed"));
    }

    #[test]
    fn child_phase_never_regresses_on_a_repeated_delivered_snapshot() {
        let root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let id = running.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(running.clone()));
        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        views.apply_child(id, AgentEvent::SessionSnapshot(settled.clone()));
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);
        assert!(!viewport_text(&views, &UiTheme::default()).contains("general"));

        // A resend of the same settled snapshot must not move the child
        // back to `AwaitingDelivery` (and so back into the live viewport).
        let change = views.apply_child(id, AgentEvent::SessionSnapshot(settled));
        assert_eq!(change, ChildChange::Updated);
        assert!(
            !viewport_text(&views, &UiTheme::default()).contains("general"),
            "a delivered child must not reappear on a repeated settled snapshot"
        );
    }

    #[test]
    fn child_phase_can_jump_straight_to_delivered_on_a_root_first_race() {
        // The root's own `SessionSnapshot` can, in principle, already show
        // the `DelegatedResult` turn before that child's own settling
        // snapshot is processed. The phase must still only move forward:
        // straight from `Running` to `Delivered`, never backward.
        let root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let id = running.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(running.clone()));
        assert!(viewport_text(&views, &UiTheme::default()).contains("general"));

        let settled = with_outcome(
            &running,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);

        assert!(!viewport_text(&views, &UiTheme::default()).contains("general"));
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
    fn inspect_key_scroll_keys_are_handled_internally() {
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
        let root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first.clone()));
        views.apply_child(second.id(), AgentEvent::SessionSnapshot(second.clone()));
        views.open_inspector(first.id());

        let action = views.inspect_key(key_event(Key::Right));

        assert_eq!(action, InspectAction::None);
        let (title, _) = views
            .inspector_frame(80, 24, &UiTheme::default(), 0)
            .expect("inspector is open");
        assert!(line_text(&title).contains("second-agent"));
    }

    // -- inspector_frame --------------------------------------------------

    #[test]
    fn inspector_frame_is_none_when_nothing_is_open() {
        let mut views = AgentViews::default();

        assert!(
            views
                .inspector_frame(80, 24, &UiTheme::default(), 0)
                .is_none()
        );
    }

    #[test]
    fn inspector_frame_surfaces_a_stored_error_for_a_known_child() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child));
        views.apply_child(id, AgentEvent::Error(AgentError::Other("boom".into())));

        let error_line = open_inspector_error(&mut views, id);

        assert!(
            error_line.is_some_and(|line| line.contains("boom")),
            "a known child's error should surface in its inspector frame"
        );
    }

    // -- picker_items -----------------------------------------------------

    #[test]
    fn picker_items_orders_by_launch_and_reports_hidden_visible_status() {
        let root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        // Apply out of launch order to prove `picker_items` sorts by
        // assignment order rather than by insertion/iteration order.
        views.apply_child(second.id(), AgentEvent::SessionSnapshot(second.clone()));
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first.clone()));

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
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child.clone()));
        let settled = with_outcome(
            &child,
            Some(RunOutcome::Failed {
                error: "boom".into(),
                incomplete_response: "partial".into(),
            }),
        );
        views.apply_child(id, AgentEvent::SessionSnapshot(settled));

        let items = views.picker_items();

        assert_eq!(items.len(), 1);
        assert!(items[0].description.contains("failed"));
        assert!(!items[0].description.contains("Space toggle"));
    }

    // -- launch order -------------------------------------------------------

    #[test]
    fn launch_seq_reflects_insertion_order_and_stays_stable_across_updates() {
        let root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let mut views = AgentViews::default();
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first.clone()));
        views.apply_child(second.id(), AgentEvent::SessionSnapshot(second.clone()));

        // Re-applying a snapshot for `first` (already tracked) must not
        // reassign its launch order to a later sequence number.
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first.clone()));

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
    fn render_cache_is_invalidated_by_a_new_snapshot_and_by_tool_progress() {
        let root = Session::new();
        let item_id = uuid::Uuid::new_v4();
        let mut child = child_with_outcome(&root, "general", None);
        child
            .turns_mut_for_test()
            .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child.clone()));
        // Populate the cache.
        let _ = views.viewport_lines(&UiTheme::default(), 0, 80, 10);
        assert!(
            views
                .children
                .get(&id)
                .expect("child tracked")
                .render_cache
                .borrow()
                .is_some(),
            "viewport_lines should have populated the cache"
        );

        // A `ToolProgress` event invalidates it.
        views.apply_child(
            id,
            AgentEvent::ToolProgress {
                tool_item_id: item_id,
                progress: crate::tool::context::ToolProgress {
                    text: "output".into(),
                    data: None,
                },
            },
        );
        assert!(
            views
                .children
                .get(&id)
                .expect("child tracked")
                .render_cache
                .borrow()
                .is_none(),
            "a new ToolProgress must invalidate the cached render"
        );

        // Re-populate, then invalidate via a new snapshot.
        let _ = views.viewport_lines(&UiTheme::default(), 0, 80, 10);
        assert!(
            views
                .children
                .get(&id)
                .expect("child tracked")
                .render_cache
                .borrow()
                .is_some()
        );
        views.apply_child(id, AgentEvent::SessionSnapshot(child));
        assert!(
            views
                .children
                .get(&id)
                .expect("child tracked")
                .render_cache
                .borrow()
                .is_none(),
            "a new SessionSnapshot must invalidate the cached render"
        );
    }

    // -- viewport_lines -----------------------------------------------------

    #[test]
    fn viewport_lines_is_empty_for_zero_width_or_height() {
        let views = AgentViews::default();
        let theme = UiTheme::default();

        assert!(views.viewport_lines(&theme, 0, 0, 10).is_empty());
        assert!(views.viewport_lines(&theme, 0, 80, 0).is_empty());
    }

    #[test]
    fn viewport_lines_orders_running_children_by_launch_and_skips_hidden() {
        let root = Session::new();
        let theme = UiTheme::default();
        let first = child_with_outcome(&root, "first-agent", None);
        let second = child_with_outcome(&root, "second-agent", None);
        let hidden = child_with_outcome(&root, "hidden-agent", None);
        let mut views = AgentViews::default();
        // `second` is applied first, so it launches first and must render first.
        views.apply_child(second.id(), AgentEvent::SessionSnapshot(second.clone()));
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first.clone()));
        views.apply_child(hidden.id(), AgentEvent::SessionSnapshot(hidden.clone()));
        assert!(views.toggle_hidden(hidden.id()));

        let text = viewport_text(&views, &theme);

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
        let root = Session::new();
        let theme = UiTheme::default();
        let child = child_with_outcome(&root, "general", None);
        let id = child.id();
        let mut views = AgentViews::default();
        views.apply_child(id, AgentEvent::SessionSnapshot(child.clone()));
        let settled = with_outcome(
            &child,
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let change = views.apply_child(id, AgentEvent::SessionSnapshot(settled.clone()));
        assert_eq!(change, ChildChange::Updated);

        let before = viewport_text(&views, &theme);
        assert!(
            before.contains("general"),
            "freshly settled child should still show until delivered:\n{before}"
        );

        let mut delivered_root = root.clone();
        assert!(delivered_root.import_child_result(&settled));
        views.record_delivered_results(&delivered_root);

        let after = viewport_text(&views, &theme);
        assert!(
            !after.contains("general"),
            "delivered child must drop out once reconciled:\n{after}"
        );
    }

    // -- other state ------------------------------------------------------

    #[test]
    fn clear_resets_child_state_and_reports_whether_the_inspector_was_open() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();
        views.apply_child(child.id(), AgentEvent::SessionSnapshot(child.clone()));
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
        let root = Session::new();
        let first = child_with_outcome(&root, "first-agent", None);
        let mut views = AgentViews::default();
        views.apply_child(first.id(), AgentEvent::SessionSnapshot(first));
        views.clear();

        let after_clear = child_with_outcome(&root, "after-clear", None);
        views.apply_child(
            after_clear.id(),
            AgentEvent::SessionSnapshot(after_clear.clone()),
        );

        assert_eq!(
            views.children.get(&after_clear.id()).unwrap().launch_seq,
            0,
            "the first child of a fresh session should start launch order at zero again"
        );
    }

    #[test]
    fn toggle_hidden_only_affects_a_still_running_child() {
        let root = Session::new();
        let running = child_with_outcome(&root, "general", None);
        let settled = child_with_outcome(
            &root,
            "done",
            Some(RunOutcome::Completed {
                response: "done".into(),
            }),
        );
        let mut views = AgentViews::default();
        views.apply_child(running.id(), AgentEvent::SessionSnapshot(running.clone()));
        views.apply_child(settled.id(), AgentEvent::SessionSnapshot(settled.clone()));

        assert!(views.toggle_hidden(running.id()));
        assert!(!views.toggle_hidden(settled.id()));
        assert!(!views.toggle_hidden(uuid::Uuid::new_v4()));
    }

    #[test]
    fn session_label_reads_the_current_delegation_label() {
        let root = Session::new();
        let child = child_with_outcome(&root, "general", None);
        let mut views = AgentViews::default();

        assert_eq!(views.session_label(child.id()), None);

        views.apply_child(child.id(), AgentEvent::SessionSnapshot(child.clone()));

        assert_eq!(views.session_label(child.id()), Some("general label"));
    }
}
