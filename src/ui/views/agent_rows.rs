//! The agent list: a `main` row, then one line per child still running and the Viewed Agent
//! whatever its state, within the rows the layout can spare. With no child rows nothing shows,
//! `main` included. [`columns`] lines the rows up.
//!
//! [`AgentRowsProps`] carries the rows [`agent_rows`](crate::ui::realm::agents::agent_rows) chose;
//! [`AgentRowsView`] projects each child's transcript at most once per change and keeps only its
//! last activity line.

mod columns;

use crate::agent::types::Session;
use crate::identity::{Same, same_vec_by};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{
    OutcomeKind, identity_color, last_non_blank_lines, session_needs_tick_reprojection,
};
use crate::ui::views::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
};
use crate::ui::views::thinking_indicator::TurnProgress;
use columns::{Activity, Entry, fit, one_line, outcome_label};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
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
    /// How long its Current Run has gone on and what it has written, whole seconds, if it has one.
    pub progress: Option<TurnProgress>,
}

#[derive(Debug, Clone)]
pub(crate) struct AgentRowsProps {
    /// The rows, in launch order.
    pub rows: imbl::Vector<AgentRow>,
    /// The Viewed Agent: its row is highlighted.
    pub viewed: Option<Uuid>,
    /// The figures of main's Current Run, if it has one.
    pub main: Option<TurnProgress>,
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
        main: Option<TurnProgress>,
        tick: usize,
        width: u16,
        theme: &UiTheme,
    ) -> Self {
        let running = rows.iter().any(|row| row.outcome.is_none());
        Self {
            rows,
            viewed,
            main,
            width,
            tick: if running { tick } else { 0 },
            theme: theme.clone(),
        }
    }
}

impl Same for AgentRowsProps {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.rows, &other.rows, |a, b| {
            a.id == b.id
                && a.outcome == b.outcome
                && a.progress == b.progress
                && a.session.same(&b.session)
        }) && self.viewed == other.viewed
            && self.main == other.main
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
        let mut entries = Vec::new();
        let mut highlighted = None;
        for row in &props.rows {
            // A row is for a delegated session.
            let Some(delegation) = row.session.delegation() else {
                continue;
            };
            let name = one_line(&delegation.definition);
            let identity = Style::default().fg(identity_color(
                &delegation.definition,
                delegation.color,
                &props.theme,
            ));
            let (marker_style, activity) = match row.outcome {
                None => {
                    let latest =
                        self.activity(row.id, &row.session, props.width.max(1), props.tick);
                    // Until it has said anything, the row says what it was asked.
                    let latest = if latest.is_empty() {
                        delegation.label.clone()
                    } else {
                        latest
                    };
                    (identity, Activity::Latest(one_line(&latest)))
                }
                Some(outcome) => {
                    let style = match outcome {
                        OutcomeKind::Completed => props.theme.badge_ok,
                        OutcomeKind::Failed => props.theme.badge_bad,
                        OutcomeKind::Cancelled | OutcomeKind::Interrupted => props.theme.muted,
                    };
                    (style, Activity::Ended(outcome_label(outcome)))
                }
            };
            if props.viewed == Some(row.id) {
                // `main` leads the list, so this row is one further down.
                highlighted = Some(entries.len() + 1);
            }
            entries.push(Entry {
                viewed: props.viewed == Some(row.id),
                marker_style,
                name,
                name_style: identity,
                activity,
                progress: row.progress,
            });
        }
        // The list is drawn only with Subagents in it: `main` joins them.
        if !entries.is_empty() {
            let viewed = props.viewed.is_none();
            if viewed {
                highlighted = Some(0);
            }
            entries.insert(
                0,
                Entry {
                    viewed,
                    marker_style: Style::default(),
                    name: "main".to_string(),
                    name_style: Style::default(),
                    activity: Activity::Latest(String::new()),
                    progress: props.main,
                },
            );
        }
        let mut lines = fit(&entries, usize::from(props.width), &props.theme);
        if let Some(at) = highlighted {
            lines[at] = std::mem::take(&mut lines[at]).patch_style(props.theme.accent_reversed);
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
                    progress: None,
                })
                .collect(),
            viewed,
            main: None,
            width: 60,
            tick: 0,
            theme: UiTheme::default(),
        }
    }

    fn text(lines: Vec<Line<'static>>) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[test]
    fn a_list_is_main_then_a_row_per_child_with_the_latest_activity() {
        let working = saying("alpha", "first\nlatest words");
        let mut view = AgentRowsView::default();
        let p = props(std::slice::from_ref(&working), None);
        assert_eq!(view.desired_height(&p, 10), 2);
        let rows = text(view.lines(10));
        assert!(rows[0].starts_with("● main"), "{rows:?}");
        assert!(
            rows[1].starts_with("○ alpha ") && rows[1].ends_with("latest words"),
            "{rows:?}"
        );
        assert_eq!(view.desired_height(&p, 0), 0);
    }

    #[test]
    fn a_child_that_has_said_nothing_shows_its_assignment_label() {
        let mut view = AgentRowsView::default();
        view.sync(&props(&[child("alpha", None)], None));
        assert!(text(view.lines(10))[1].ends_with("alpha label"));
    }

    #[test]
    fn no_child_rows_draw_nothing_not_even_main() {
        let mut view = AgentRowsView::default();
        let p = props(&[], None);
        assert_eq!(view.desired_height(&p, 10), 0);
        assert!(view.lines(10).is_empty());
    }

    #[test]
    fn the_viewed_agent_is_the_filled_dot_and_main_is_when_nothing_is_viewed() {
        let (a, b) = (child("alpha", None), child("beta", None));
        let mut view = AgentRowsView::default();
        view.sync(&props(&[a.clone(), b.clone()], Some(b.id())));
        let rows = text(view.lines(10));
        assert!(rows[0].starts_with("○ main"), "{rows:?}");
        assert!(rows[1].starts_with("○ alpha"), "{rows:?}");
        assert!(rows[2].starts_with("● beta"), "{rows:?}");
        view.sync(&props(&[a, b], None));
        assert!(text(view.lines(10))[0].starts_with("● main"));
    }

    #[test]
    fn a_row_truncates_to_the_width() {
        let long = saying("alpha", &"word ".repeat(40));
        let mut view = AgentRowsView::default();
        for width in [60, 30, 12, 5, 3, 2, 1] {
            let mut p = props(std::slice::from_ref(&long), None);
            p.width = width;
            view.sync(&p);
            let rows = view.lines(10);
            assert_eq!(rows.len(), 2, "width {width}");
            assert!(
                rows.iter().all(|row| row.width() <= usize::from(width)),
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
        assert_ne!(rows[1].style, reversed);
        assert_eq!(rows[2].style, reversed);
    }

    #[test]
    fn rows_beyond_the_budget_fold_into_more_and_keep_the_highlighted_row_shown() {
        let children: Vec<_> = (0..5).map(|i| child(&format!("agent{i}"), None)).collect();
        let mut view = AgentRowsView::default();

        view.sync(&props(&children, None));
        let rows = text(view.lines(3));
        assert_eq!(rows.len(), 3);
        assert!(rows[0].contains("main") && rows[1].contains("agent0"));
        assert_eq!(rows[2], "+4 more");

        view.sync(&props(&children, Some(children[4].id())));
        let rows = text(view.lines(3));
        assert_eq!(rows.len(), 3);
        assert!(rows[1].contains("agent4"), "{rows:?}");
        assert_eq!(rows[2], "+4 more");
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
            assert!(lines[1].to_string().contains(label), "{label}: {lines:?}");
            assert_eq!(lines[1].spans[0].style.fg, colour, "{label}");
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
