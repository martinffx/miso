//! The Agent List: a `main` row, then one line per child still running and the Viewed Agent
//! whatever its state, within the rows the layout can spare. With no child rows nothing shows,
//! `main` included. [`columns`] lines the rows up.
//!
//! [`AgentRowsProps`] carries the rows [`agent_rows`](crate::ui::realm::agents::agent_rows) chose;
//! [`AgentRowsView`] projects each child's transcript at most once per change and keeps only its
//! last activity line.

mod columns;

use crate::agent::types::Session;
use crate::identity::{Same, same_vec_by};
use crate::ui::components::agent_header::{OutcomeKind, identity_color, last_non_blank_lines};
use crate::ui::components::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
};
use crate::ui::components::text::one_line;
use crate::ui::components::theme::UiTheme;
use crate::ui::components::thinking_indicator::TurnProgress;
use columns::{Activity, Entry, Mark, fit};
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
    /// The Viewed Agent: its row carries the filled dot.
    pub viewed: Option<Uuid>,
    /// The list has the keys: the Viewed Agent's row carries the cursor instead of the dot.
    pub cursor: bool,
    /// The figures of main's Current Run, if it has one.
    pub main: Option<TurnProgress>,
    pub width: u16,
    pub theme: UiTheme,
}

impl AgentRowsProps {
    pub(crate) fn new(
        rows: imbl::Vector<AgentRow>,
        viewed: Option<Uuid>,
        main: Option<TurnProgress>,
        width: u16,
        theme: &UiTheme,
    ) -> Self {
        Self {
            rows,
            viewed,
            cursor: false,
            main,
            width,
            theme: theme.clone(),
        }
    }

    /// The same props with the cursor drawn or not.
    pub(crate) fn with_cursor(self, cursor: bool) -> Self {
        Self { cursor, ..self }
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
            && self.cursor == other.cursor
            && self.main == other.main
            && self.width == other.width
            && self.theme == other.theme
    }
}

/// One child's projection, reused while its Session is the same one.
struct ChildCache {
    session: Session,
    turns: TurnRenderCache,
    rendered: Option<(u16, Arc<RenderedSession>)>,
}

#[derive(Default)]
pub(crate) struct AgentRowsView {
    /// One line per row.
    lines: Vec<Line<'static>>,
    /// The line of the Viewed Agent, if it has a row.
    viewed_at: Option<usize>,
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
    /// child or the width changed.
    fn activity(&mut self, id: Uuid, session: &Session, width: u16) -> String {
        let cache = self.caches.entry(id).or_insert_with(|| ChildCache {
            session: session.clone(),
            turns: TurnRenderCache::default(),
            rendered: None,
        });
        if !cache.session.same(session) {
            cache.session = session.clone();
            cache.rendered = None;
        }
        if cache.rendered.as_ref().is_none_or(|(w, _)| *w != width) {
            let rendered = render_session_cached(
                session,
                RenderContext {
                    theme: &self.theme,
                    width,
                    thinking_tick: 0,
                    // The latest call header, not a body or a running shell's output.
                    verbosity: Verbosity::Quiet,
                },
                &std::collections::HashMap::new(),
                false,
                &mut cache.turns,
            );
            cache.rendered = Some((width, Arc::new(rendered)));
        }
        cache
            .rendered
            .as_ref()
            .and_then(|(_, rendered)| last_non_blank_lines(rendered, 1).pop())
            .map(|line| line.to_string().trim().to_string())
            .unwrap_or_default()
    }

    /// The rows fitted to `height` lines. When they do not fit, a window that keeps the
    /// Viewed Agent's row in view and a "+N more" line for the rest.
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
            .viewed_at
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
            .map(|(_, rendered)| Arc::clone(rendered))
    }
}

/// The mark of a row: the cursor is on the Viewed Agent's row.
fn mark(viewed: bool, cursor: bool) -> Mark {
    match (viewed, cursor) {
        (false, _) => Mark::Other,
        (true, false) => Mark::Viewed,
        (true, true) => Mark::Cursor,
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
        let mut viewed_at = None;
        for row in &props.rows {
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
                    let latest = self.activity(row.id, &row.session, props.width.max(1));
                    // Until it has said anything, the row says what it was asked.
                    let latest = if latest.is_empty() {
                        delegation.label.clone()
                    } else {
                        latest
                    };
                    (identity, Activity::Latest(one_line(&latest)))
                }
                Some(outcome) => (
                    outcome.style(&props.theme),
                    Activity::Ended(outcome.label()),
                ),
            };
            if props.viewed == Some(row.id) {
                viewed_at = Some(entries.len() + 1);
            }
            entries.push(Entry {
                mark: mark(props.viewed == Some(row.id), props.cursor),
                marker_style,
                name,
                name_style: identity,
                activity,
                progress: row.progress,
            });
        }
        if !entries.is_empty() {
            let viewed = props.viewed.is_none();
            if viewed {
                viewed_at = Some(0);
            }
            entries.insert(
                0,
                Entry {
                    mark: mark(viewed, props.cursor),
                    marker_style: Style::default(),
                    name: "main".to_string(),
                    name_style: Style::default(),
                    activity: Activity::Latest(String::new()),
                    progress: props.main,
                },
            );
        }
        self.lines = fit(&entries, usize::from(props.width), &props.theme);
        self.viewed_at = viewed_at;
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
            cursor: false,
            main: None,
            width: 60,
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
    fn the_cursor_replaces_the_dot_on_the_viewed_row_only() {
        let (a, b) = (child("alpha", None), child("beta", None));
        let mut view = AgentRowsView::default();
        view.sync(&props(&[a.clone(), b.clone()], Some(b.id())).with_cursor(true));
        let rows = text(view.lines(10));
        assert!(rows[0].starts_with("○ main"), "{rows:?}");
        assert!(rows[1].starts_with("○ alpha"), "{rows:?}");
        assert!(rows[2].starts_with("❯ beta"), "{rows:?}");
        view.sync(&props(&[a, b], None).with_cursor(true));
        let on_main = text(view.lines(10));
        assert!(on_main[0].starts_with("❯ main"), "{on_main:?}");
        assert!(on_main[1].starts_with("○ alpha"), "{on_main:?}");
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
    fn the_viewed_childs_row_is_marked_by_the_dot_alone() {
        let (a, b) = (child("alpha", None), child("beta", None));
        let mut view = AgentRowsView::default();
        view.sync(&props(&[a.clone(), b.clone()], Some(b.id())));
        let reversed = UiTheme::default().accent_reversed;
        assert!(view.lines(10).iter().all(|row| row.style != reversed));
    }

    #[test]
    fn rows_beyond_the_budget_fold_into_more_and_keep_the_viewed_row_shown() {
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

        view.sync(&props(std::slice::from_ref(&running), None));
        let second = view.rendered_for_test(running.id()).unwrap();
        assert!(
            Arc::ptr_eq(&first, &second),
            "the same props must not reproject"
        );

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
