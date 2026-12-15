//! The Agent Rows: one line per child still running, plus the Viewed Agent whatever its state,
//! within the rows the layout can spare.
//!
//! [`AgentRowsProps`] carries the rows [`agent_rows`](crate::ui::realm::agents::agent_rows) chose;
//! [`AgentRowsView`] projects each child's transcript at most once per change and keeps only its
//! last activity line.

use crate::agent::types::Session;
use crate::identity::{Same, same_vec_by};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{
    OutcomeKind, header_for, last_non_blank_lines, session_needs_tick_reprojection,
};
use crate::ui::views::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
    truncate_to_display_width,
};
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// One row to draw: a delegated child and how its run ended, if it has.
#[derive(Debug, Clone)]
pub(crate) struct AgentRow {
    pub id: Uuid,
    pub session: Session,
    pub outcome: Option<OutcomeKind>,
}

#[derive(Debug, Clone)]
pub(crate) struct AgentRowsProps {
    /// The rows, in launch order.
    pub rows: imbl::Vector<AgentRow>,
    /// The Viewed Agent: its row is highlighted.
    pub viewed: Option<Uuid>,
    pub width: u16,
    /// Zero unless some child is still running, so idle ticks change nothing.
    pub tick: usize,
    pub theme: UiTheme,
}

impl AgentRowsProps {
    /// The props for `rows`. `tick` is passed on only while some child still runs.
    pub(crate) fn new(
        rows: imbl::Vector<AgentRow>,
        viewed: Option<Uuid>,
        tick: usize,
        width: u16,
        theme: &UiTheme,
    ) -> Self {
        let running = rows.iter().any(|row| row.outcome.is_none());
        Self {
            rows,
            viewed,
            width,
            tick: if running { tick } else { 0 },
            theme: theme.clone(),
        }
    }
}

impl Same for AgentRowsProps {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.rows, &other.rows, |a, b| {
            a.id == b.id && a.outcome == b.outcome && a.session.same(&b.session)
        }) && self.viewed == other.viewed
            && self.width == other.width
            && self.tick == other.tick
            && self.theme == other.theme
    }
}

/// One child's projection, reused while its Session is the same one.
struct ChildCache {
    session: Session,
    turns: TurnRenderCache,
    rendered: Option<(u16, usize, Arc<RenderedSession>)>,
}

#[derive(Default)]
pub(crate) struct AgentRowsView {
    /// One line per row.
    lines: Vec<Line<'static>>,
    /// The line of the Viewed Agent, if it has a row.
    highlighted: Option<usize>,
    caches: HashMap<Uuid, ChildCache>,
    theme: UiTheme,
    width: u16,
    /// The props the rows were last built from; equal props rebuild nothing.
    props: Option<AgentRowsProps>,
}

impl AgentRowsView {
    /// Rows taken within `max_height`, 0 when there is nothing to show.
    pub(crate) fn desired_height(&mut self, props: &AgentRowsProps, max_height: u16) -> u16 {
        self.sync(props);
        u16::try_from(self.lines(max_height).len()).unwrap_or(u16::MAX)
    }

    /// Draws the rows fitted to `area`.
    pub(crate) fn draw(&mut self, props: &AgentRowsProps, area: Rect, frame: &mut Frame) {
        self.sync(props);
        frame.render_widget(Paragraph::new(self.lines(area.height)), area);
    }

    /// Rebuilds the rows when `props` are not the ones they were built from.
    fn sync(&mut self, props: &AgentRowsProps) {
        if self.props.as_ref().is_some_and(|last| props.same(last)) {
            return;
        }
        self.rebuild(props);
        self.props = Some(props.clone());
    }

    /// The last non-blank line of the child's transcript at `width`, projected only when the
    /// child, the width or the thinking tick changed.
    fn activity(&mut self, id: Uuid, session: &Session, width: u16, tick: usize) -> String {
        let tick = if session_needs_tick_reprojection(session) {
            tick
        } else {
            0
        };
        let cache = self.caches.entry(id).or_insert_with(|| ChildCache {
            session: session.clone(),
            turns: TurnRenderCache::default(),
            rendered: None,
        });
        if !cache.session.same(session) {
            cache.session = session.clone();
            cache.rendered = None;
        }
        if cache
            .rendered
            .as_ref()
            .is_none_or(|(w, t, _)| (*w, *t) != (width, tick))
        {
            let rendered = render_session_cached(
                session,
                RenderContext {
                    theme: &self.theme,
                    width,
                    thinking_tick: tick,
                    // A running child's activity shows its latest call header, not its body or
                    // the output of a running shell.
                    verbosity: Verbosity::Quiet,
                },
                &std::collections::HashMap::new(),
                false,
                &mut cache.turns,
            );
            cache.rendered = Some((width, tick, Arc::new(rendered)));
        }
        cache
            .rendered
            .as_ref()
            .and_then(|(_, _, rendered)| last_non_blank_lines(rendered, 1).pop())
            .map(|line| line.to_string().trim().to_string())
            .unwrap_or_default()
    }

    /// The rows fitted to `height` lines. When they do not fit, a window that keeps the
    /// highlighted row in view and a "+N more" line for the rest.
    pub(crate) fn lines(&self, height: u16) -> Vec<Line<'static>> {
        let height = usize::from(height);
        let count = self.lines.len();
        if height == 0 || self.width == 0 || count == 0 {
            return Vec::new();
        }
        if count <= height {
            return self.lines.clone();
        }
        let visible = height.saturating_sub(1).max(1);
        let start = self
            .highlighted
            .map_or(0, |at| (at + 1).saturating_sub(visible));
        let mut lines = self.lines[start..start + visible].to_vec();
        if height > visible {
            lines.push(Line::from(Span::styled(
                format!("+{} more", count - visible),
                self.theme.muted,
            )));
        }
        lines
    }

    #[cfg(test)]
    pub(crate) fn rendered_for_test(&self, id: Uuid) -> Option<Arc<RenderedSession>> {
        self.caches
            .get(&id)?
            .rendered
            .as_ref()
            .map(|(_, _, rendered)| Arc::clone(rendered))
    }
}

impl AgentRowsView {
    fn rebuild(&mut self, props: &AgentRowsProps) {
        if self.theme != props.theme {
            self.caches.clear();
            self.theme = props.theme.clone();
        }
        self.width = props.width;
        let known: HashSet<Uuid> = props.rows.iter().map(|row| row.id).collect();
        self.caches.retain(|id, _| known.contains(id));
        let mut lines = Vec::new();
        let mut highlighted = None;
        for row in &props.rows {
            // A row is for a delegated session.
            let Some(delegation) = row.session.delegation() else {
                continue;
            };
            let activity = self.activity(row.id, &row.session, props.width.max(1), props.tick);
            let mut line = header_for(
                &delegation.definition,
                delegation.color,
                &delegation.label,
                row.outcome,
                &props.theme,
                props.tick,
                props.width,
            );
            let room = usize::from(props.width).saturating_sub(line.width() + 3);
            if room > 0 && !activity.is_empty() {
                line.spans.push(Span::styled(
                    format!(" · {}", truncate_to_display_width(&activity, room)),
                    props.theme.muted,
                ));
            }
            if props.viewed == Some(row.id) {
                highlighted = Some(lines.len());
                line = line.patch_style(props.theme.accent_reversed);
            }
            lines.push(line);
        }
        self.lines = lines;
        self.highlighted = highlighted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item,
        ResponseItem, RunOutcome, Turn, TurnStatus,
    };

    fn child(definition: &str, outcome: Option<RunOutcome>) -> Session {
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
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

    fn saying(definition: &str, text: &str) -> Session {
        let mut session = child(definition, None);
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::Utc::now(),
                vec![Item::Response(ResponseItem::for_test(text))],
            )));
        session
    }

    fn props(children: &[Session], viewed: Option<Uuid>) -> AgentRowsProps {
        AgentRowsProps {
            rows: children
                .iter()
                .map(|s| AgentRow {
                    id: s.id(),
                    session: s.clone(),
                    outcome: s
                        .delegation()
                        .and_then(|d| d.outcome())
                        .map(OutcomeKind::from),
                })
                .collect(),
            viewed,
            width: 60,
            tick: 0,
            theme: UiTheme::default(),
        }
    }

    fn text(lines: Vec<Line<'static>>) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[test]
    fn a_row_is_one_line_with_dot_badge_label_and_the_latest_activity() {
        let working = saying("alpha", "first\nlatest words");
        let mut view = AgentRowsView::default();
        let p = props(std::slice::from_ref(&working), None);
        assert_eq!(view.desired_height(&p, 10), 1);
        let rows = view.lines(10);
        assert_eq!(rows.len(), 1);
        let row = rows[0].to_string();
        assert!(row.starts_with("⏺  alpha "), "{row}");
        assert!(
            row.contains("alpha label") && row.ends_with("latest words"),
            "{row}"
        );
        assert_eq!(view.desired_height(&p, 0), 0);
    }

    #[test]
    fn a_row_truncates_to_the_width() {
        let long = saying("alpha", &"word ".repeat(40));
        let mut view = AgentRowsView::default();
        for width in [60, 30, 12, 5] {
            let mut p = props(std::slice::from_ref(&long), None);
            p.width = width;
            view.sync(&p);
            let rows = view.lines(10);
            assert_eq!(rows.len(), 1, "width {width}");
            assert!(
                rows[0].width() <= usize::from(width),
                "width {width}: {rows:?}"
            );
        }
    }

    #[test]
    fn the_viewed_childs_row_is_highlighted() {
        let (a, b) = (child("alpha", None), child("beta", None));
        let mut view = AgentRowsView::default();
        view.sync(&props(&[a.clone(), b.clone()], Some(b.id())));
        let rows = view.lines(10);
        let reversed = UiTheme::default().accent_reversed;
        assert_ne!(rows[0].style, reversed);
        assert_eq!(rows[1].style, reversed);
    }

    #[test]
    fn rows_beyond_the_budget_fold_into_more_and_keep_the_highlighted_row_shown() {
        let children: Vec<_> = (0..5).map(|i| child(&format!("agent{i}"), None)).collect();
        let mut view = AgentRowsView::default();

        view.sync(&props(&children, None));
        let rows = text(view.lines(3));
        assert_eq!(rows.len(), 3);
        assert!(rows[0].contains("agent0") && rows[1].contains("agent1"));
        assert_eq!(rows[2], "+3 more");

        view.sync(&props(&children, Some(children[4].id())));
        let rows = text(view.lines(3));
        assert_eq!(rows.len(), 3);
        assert!(rows[1].contains("agent4"), "{rows:?}");
        assert_eq!(rows[2], "+3 more");
        let highlighted = view.lines(3);
        assert_eq!(highlighted[1].style, UiTheme::default().accent_reversed);

        // One line: the highlighted row alone.
        let rows = text(view.lines(1));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("agent4"));
    }

    #[test]
    fn an_unchanged_child_keeps_its_projection_and_a_new_version_replaces_it() {
        let running = child("alpha", None);
        let mut view = AgentRowsView::default();
        view.sync(&props(std::slice::from_ref(&running), None));
        let first = view.rendered_for_test(running.id()).unwrap();

        let mut p = props(std::slice::from_ref(&running), None);
        p.tick = 5;
        view.sync(&p);
        let second = view.rendered_for_test(running.id()).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "idle tick must not reproject");

        let mut changed = running.clone();
        changed
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()));
        view.sync(&props(&[changed], None));
        let third = view.rendered_for_test(running.id()).unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
    }

    #[test]
    fn a_viewed_child_that_finished_names_its_outcome_in_its_own_colour() {
        let theme = UiTheme::default();
        for (outcome, label, colour) in [
            (
                RunOutcome::Completed {
                    response: "done".into(),
                },
                "completed",
                theme.badge_ok.fg,
            ),
            (
                RunOutcome::Failed {
                    error: "failed provider".into(),
                    incomplete_response: "partial".into(),
                },
                "failed",
                theme.badge_bad.fg,
            ),
            (
                RunOutcome::Cancelled {
                    incomplete_response: "partial".into(),
                },
                "canceled",
                theme.muted.fg,
            ),
            (
                RunOutcome::Interrupted {
                    incomplete_response: "partial".into(),
                },
                "interrupted",
                theme.muted.fg,
            ),
        ] {
            let mut view = AgentRowsView::default();
            view.sync(&props(&[child("worker", Some(outcome))], None));
            let lines = view.lines(10);
            assert!(lines[0].to_string().contains(label), "{label}: {lines:?}");
            assert_eq!(lines[0].spans[0].style.fg, colour, "{label}");
        }
    }

    #[test]
    fn zero_width_draws_nothing() {
        let mut view = AgentRowsView::default();
        let mut p = props(&[child("alpha", None)], None);
        p.width = 0;
        view.sync(&p);
        assert!(view.lines(10).is_empty());
    }
}
