//! The Stream Section: the live tail of the stream, and the commit of stable lines to scrollback.
//!
//! [`StreamSection`] owns the planning: it renders the Session, inserts each newly stable line into
//! scrollback exactly once, and keeps the lines still live. The Stream Component draws the tail of
//! those live lines from [`StreamProps`] and never plans or commits.

use super::tool_progress::tool_progress_output;
use crate::agent::types::{DelegationMetadata, ItemId, Session, Turn};
use crate::identity::{Same, same_map, same_vec_by};
use crate::ui::components::projection::{
    CommitBoundary, RenderContext, RenderedSession, TurnRenderCache, Verbosity,
    committed_prefix_line_count, plan_line_commit, render_session_cached,
};
use crate::ui::components::theme::UiTheme;
use ratatui::text::Line;
use std::io;
use std::sync::Arc;

/// What line counts were measured at: they change with either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Measure {
    width: u16,
    verbosity: Verbosity,
}

/// Where the last scrollback commit ended and what it was measured at. Re-measured against the
/// live Session when the width or the Verbosity changes.
struct CommittedBoundary {
    boundary: Option<CommitBoundary>,
    measure: Measure,
}

/// What a sync needs besides the Session.
pub(crate) struct SyncInputs<'a> {
    pub session: &'a Session,
    pub theme: &'a UiTheme,
    pub width: u16,
    /// The animation tick, or 0 when nothing on screen animates.
    pub thinking_tick: usize,
    pub verbosity: Verbosity,
    /// The clock in whole Unix seconds, for a running shell's timer; `None` while no shell runs,
    /// so the section replans for the clock only then.
    pub clock_secs: Option<i64>,
}

/// The inputs of the last plan: the Session slices that shape the rendered lines, by identity, and
/// the UI state that does.
struct Memo {
    turns: imbl::Vector<Arc<Turn>>,
    delegation: Option<DelegationMetadata>,
    tool_progress: imbl::HashMap<ItemId, Arc<crate::tool::context::ToolProgress>>,
    theme: UiTheme,
    width: u16,
    thinking_tick: usize,
    verbosity: Verbosity,
    clock_secs: Option<i64>,
}

impl Memo {
    fn of(inputs: &SyncInputs) -> Self {
        Self {
            turns: inputs.session.turns().clone(),
            delegation: inputs.session.delegation().cloned(),
            tool_progress: inputs.session.live().tool_progress().clone(),
            theme: inputs.theme.clone(),
            width: inputs.width,
            thinking_tick: inputs.thinking_tick,
            verbosity: inputs.verbosity,
            clock_secs: inputs.clock_secs,
        }
    }

    fn matches(&self, inputs: &SyncInputs) -> bool {
        let session = inputs.session;
        self.width == inputs.width
            && self.thinking_tick == inputs.thinking_tick
            && self.verbosity == inputs.verbosity
            && self.clock_secs == inputs.clock_secs
            && &self.theme == inputs.theme
            && same_vec_by(&self.turns, session.turns(), |a, b| a.same(b))
            && same_map(&self.tool_progress, session.live().tool_progress())
            && self.delegation.as_ref() == session.delegation()
    }
}

/// Owns the rendered stream section and its position in native scrollback.
#[derive(Default)]
pub(crate) struct StreamSection {
    /// Finished turns of the last render, so only turns whose `Arc` changed are projected.
    cache: TurnRenderCache,
    memo: Option<Memo>,
    rendered: Arc<RenderedSession>,
    committed_line_cursor: usize,
    committed_boundary: Option<CommittedBoundary>,
    /// The Session all of the above belongs to. A different Session id starts an empty section,
    /// so a new Session needs no imperative reset; `None` until the first sync adopts one.
    session_id: Option<uuid::Uuid>,
}

impl StreamSection {
    /// Keys the section to `id`: another Session's id empties it (nothing of the old Session's
    /// scrollback position or render survives), and the first id is adopted as it is.
    fn keyed_to(&mut self, id: uuid::Uuid) {
        if self.session_id.is_some_and(|keyed| keyed != id) {
            *self = Self::default();
        }
        self.session_id = Some(id);
    }

    #[cfg(test)]
    pub(crate) fn rendered(&self) -> &Arc<RenderedSession> {
        &self.rendered
    }

    /// The lines not yet committed: what the layout reserves room for.
    pub(crate) fn live_line_count(&self) -> usize {
        self.rendered
            .len()
            .saturating_sub(self.committed_line_cursor)
    }

    /// Commit scrollback to the committed prefix of `inputs.session`, passing each batch of newly
    /// stable lines to `insert` exactly once. Idempotent: it does nothing when the inputs are the ones of
    /// the last sync. A failed `insert` leaves the lines uncommitted, so they stay in the live tail.
    pub(crate) fn sync(
        &mut self,
        inputs: &SyncInputs,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        self.keyed_to(inputs.session.id());
        if self.memo.as_ref().is_some_and(|memo| memo.matches(inputs)) {
            return;
        }
        let SyncInputs {
            session,
            theme,
            width,
            thinking_tick,
            verbosity,
            clock_secs,
        } = *inputs;
        let measure = Measure { width, verbosity };
        let rendered = Arc::new(render_session_cached(
            session,
            RenderContext {
                theme,
                width,
                thinking_tick,
                verbosity,
            },
            &tool_progress_output(session, clock_secs),
            true,
            &mut self.cache,
        ));
        self.remeasure(inputs, rendered.stable_line_count);
        let plan = plan_line_commit(&rendered, self.committed_line_cursor);
        let inserted = plan.newly_committed.is_empty()
            || match insert(plan.newly_committed) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "failed to insert finalized output into terminal history");
                    false
                }
            };
        if inserted {
            if self.committed_line_cursor != plan.next_committed_line_count
                || self.committed_boundary.is_none()
            {
                self.committed_boundary = Some(CommittedBoundary {
                    boundary: rendered.boundary.clone(),
                    measure,
                });
            } else if let Some(committed) = self.committed_boundary.as_mut() {
                committed.measure = measure;
            }
            self.committed_line_cursor = plan.next_committed_line_count;
        }
        self.rendered = rendered;
        // A failed insert is not memoised, so the next sync retries it.
        self.memo = inserted.then(|| Memo::of(inputs));
    }

    /// Re-measures the committed cursor when the width or the Verbosity differs from what it was
    /// measured at: the same committed logical prefix at the new measure, because the old physical
    /// line count would duplicate or drop history. `fallback` is used if the boundary is lost.
    fn remeasure(&mut self, inputs: &SyncInputs, fallback: usize) {
        let measure = Measure {
            width: inputs.width,
            verbosity: inputs.verbosity,
        };
        let Some(committed) = &mut self.committed_boundary else {
            return;
        };
        if committed.measure == measure {
            return;
        }
        committed.measure = measure;
        self.committed_line_cursor = committed_prefix_line_count(
            inputs.session,
            committed.boundary.as_ref(),
            inputs.theme,
            inputs.width,
            inputs.thinking_tick,
            inputs.verbosity,
        )
        .unwrap_or_else(|| {
            tracing::warn!("committed boundary missing from the live session");
            fallback
        });
    }

    /// Commit every stable line of `rendered` (the Session at `inputs`) not yet in scrollback, for
    /// the final flush before exit. A width or Verbosity change since the last sync is re-measured
    /// first, so no line is inserted twice or skipped.
    pub(crate) fn flush_stable(
        &mut self,
        inputs: &SyncInputs,
        rendered: &RenderedSession,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        self.keyed_to(inputs.session.id());
        let measure = Measure {
            width: inputs.width,
            verbosity: inputs.verbosity,
        };
        let flush_until = rendered.stable_line_count.min(rendered.len());
        self.remeasure(inputs, flush_until);
        if let Some(committed) = self.committed_boundary.as_mut() {
            committed.measure = measure;
        }
        let committed = self.committed_line_cursor.min(flush_until);
        if committed >= flush_until {
            return;
        }
        if let Err(error) = insert(rendered.range(committed..flush_until)) {
            tracing::warn!(%error, "failed to flush stable output into terminal history");
            return;
        }
        self.committed_line_cursor = flush_until;
        self.committed_boundary = Some(CommittedBoundary {
            boundary: rendered.boundary.clone(),
            measure,
        });
    }

    /// A section that already shows `rendered` with `committed_line_cursor` lines in scrollback.
    #[cfg(test)]
    pub(crate) fn showing_for_test(
        rendered: Arc<RenderedSession>,
        committed_line_cursor: usize,
    ) -> Self {
        Self {
            rendered,
            committed_line_cursor,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn set_committed_line_cursor_for_test(&mut self, cursor: usize) {
        self.committed_line_cursor = cursor;
    }

    pub(crate) fn props(&self, theme: &UiTheme) -> StreamProps {
        StreamProps {
            rendered: Arc::clone(&self.rendered),
            committed_line_cursor: self.committed_line_cursor,
            theme: theme.clone(),
        }
    }
}

/// What the Stream Section view draws.
#[derive(Clone)]
pub(crate) struct StreamProps {
    pub rendered: Arc<RenderedSession>,
    pub committed_line_cursor: usize,
    pub theme: UiTheme,
}

impl Same for StreamProps {
    fn same(&self, other: &Self) -> bool {
        self.rendered.same(&other.rendered)
            && self.committed_line_cursor == other.committed_line_cursor
            && self.theme == other.theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::apply_decider;

    fn rendered(count: usize, stable: usize) -> Arc<RenderedSession> {
        let lines = (0..count)
            .map(|n| Line::from(format!("line {n}")))
            .collect();
        let mut rendered = RenderedSession::from_lines(lines);
        rendered.stable_line_count = stable;
        Arc::new(rendered)
    }

    #[test]
    fn props_are_the_same_only_for_the_same_rendering_cursor_and_theme() {
        let base = StreamProps {
            rendered: rendered(2, 0),
            committed_line_cursor: 0,
            theme: crate::ui::components::theme::default_theme(),
        };
        assert!(base.same(&base.clone()));
        assert!(!base.same(&StreamProps {
            rendered: rendered(2, 0),
            ..base.clone()
        }));
        assert!(!base.same(&StreamProps {
            committed_line_cursor: 1,
            ..base.clone()
        }));
        assert!(!base.same(&StreamProps {
            theme: crate::ui::components::theme::resolve("dracula"),
            ..base.clone()
        }));
    }

    fn inputs<'a>(
        session: &'a Session,
        theme: &'a UiTheme,
        width: u16,
        thinking_tick: usize,
    ) -> SyncInputs<'a> {
        SyncInputs {
            session,
            theme,
            width,
            thinking_tick,
            verbosity: Verbosity::Verbose,
            clock_secs: None,
        }
    }

    /// The plan is rebuilt only when what shapes it changes: width, theme, tick or the Session.
    /// Screen height is not an input at all.
    #[test]
    fn sync_replans_only_when_width_theme_tick_or_session_change() {
        let theme = crate::ui::components::theme::default_theme();
        let mut session = Session::default();
        apply_decider(&mut session, |s| {
            s.create_pending_user_turn(crate::agent::types::UserMessage::new("hello"))
        })
        .unwrap();
        let mut section = StreamSection::default();
        let other_theme = crate::ui::components::theme::catppuccin_theme();

        section.sync(&inputs(&session, &theme, 80, 0), |_| Ok(()));
        let built = Arc::clone(section.rendered());
        section.sync(&inputs(&session, &theme, 80, 0), |_| Ok(()));
        assert!(
            Arc::ptr_eq(&built, section.rendered()),
            "same inputs reuse the plan"
        );
        section.sync(&inputs(&session, &theme, 30, 0), |_| Ok(()));
        let after_width = Arc::clone(section.rendered());
        assert!(!Arc::ptr_eq(&built, &after_width), "a width change replans");
        section.sync(&inputs(&session, &other_theme, 30, 0), |_| Ok(()));
        let after_theme = Arc::clone(section.rendered());
        assert!(
            !Arc::ptr_eq(&after_width, &after_theme),
            "a theme change replans"
        );
        section.sync(&inputs(&session, &other_theme, 30, 1), |_| Ok(()));
        let after_tick = Arc::clone(section.rendered());
        assert!(
            !Arc::ptr_eq(&after_theme, &after_tick),
            "a thinking tick change replans"
        );
        session.turns_mut_for_test().push(Turn::Assistant(
            crate::agent::types::AssistantTurn::for_test(
                crate::agent::types::TurnStatus::Finalized,
                chrono::Utc::now(),
                vec![],
            ),
        ));
        section.sync(&inputs(&session, &other_theme, 30, 1), |_| Ok(()));
        assert!(
            !Arc::ptr_eq(&after_tick, section.rendered()),
            "a Session change replans"
        );
    }
}

#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod toggle_tests;
