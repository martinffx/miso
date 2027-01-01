//! The Agent List: a `main` row, then one line per child still running, and the Viewed Agent
//! and the highlighted one whatever their state, within the rows the layout can spare. With no child rows nothing shows,
//! `main` included. [`columns`] lines the rows up.
//!
//! [`AgentRowsProps`] carries the rows the application's `agent_rows` chose;
//! [`AgentRowsView`] projects each child's transcript at most once per change and keeps only its
//! last activity line.

mod columns;

use crate::agent_header::{OutcomeKind, identity_color, last_non_blank_lines};
use crate::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
};
use crate::text::one_line;
use crate::theme::UiTheme;
use crate::thinking_indicator::TurnProgress;
use columns::{Activity, Entry, Mark, fit};
use miso_core::identity::{Same, same_vec_by};
use miso_core::types::{AgentColor, Excerpt};
use miso_core::view_state::ListCursor;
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
pub struct AgentRow {
    pub id: Uuid,
    pub definition: String,
    pub label: String,
    pub color: Option<AgentColor>,
    /// The child's Session, once loaded.
    pub session: Option<Excerpt>,
    pub outcome: Option<OutcomeKind>,
    /// How long its Current Run has gone on and what it has written, whole seconds, if it has one.
    pub progress: Option<TurnProgress>,
    /// What its Provider Pause reads, shown as its latest activity while it runs.
    pub wait: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgentRowsProps {
    /// The rows, in launch order.
    pub rows: imbl::Vector<AgentRow>,
    /// The Viewed Agent: its row carries the filled dot.
    pub viewed: Option<Uuid>,
    /// The highlighted row while the list has the keys: it carries the cursor, over the dot.
    pub cursor: Option<ListCursor>,
    /// The figures of main's Current Run, if it has one.
    pub main: Option<TurnProgress>,
    pub width: u16,
    pub theme: UiTheme,
}

impl AgentRowsProps {
    pub fn new(
        rows: imbl::Vector<AgentRow>,
        viewed: Option<Uuid>,
        main: Option<TurnProgress>,
        width: u16,
        theme: &UiTheme,
    ) -> Self {
        Self {
            rows,
            viewed,
            cursor: None,
            main,
            width,
            theme: theme.clone(),
        }
    }

    /// The same props with the cursor on this row, or not drawn.
    pub fn with_cursor(self, cursor: Option<ListCursor>) -> Self {
        Self { cursor, ..self }
    }
}

impl Same for AgentRowsProps {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.rows, &other.rows, |a, b| {
            a.id == b.id
                && a.outcome == b.outcome
                && a.progress == b.progress
                && a.wait == b.wait
                && a.definition == b.definition
                && a.label == b.label
                && a.color == b.color
                && match (&a.session, &b.session) {
                    (Some(a), Some(b)) => a.same(b),
                    (None, None) => true,
                    _ => false,
                }
        }) && self.viewed == other.viewed
            && self.cursor == other.cursor
            && self.main == other.main
            && self.width == other.width
            && self.theme == other.theme
    }
}

/// One child's projection, reused while its Session is the same one.
struct ChildCache {
    session: Excerpt,
    turns: TurnRenderCache,
    rendered: Option<(u16, Arc<RenderedSession>)>,
}

#[derive(Default)]
pub struct AgentRowsView {
    /// One line per row.
    lines: Vec<Line<'static>>,
    /// The line kept in view: the cursor's, else the Viewed Agent's, if it has a row.
    shown_at: Option<usize>,
    caches: HashMap<Uuid, ChildCache>,
    theme: UiTheme,
    width: u16,
    /// The props the rows were last built from; equal props rebuild nothing.
    props: Option<AgentRowsProps>,
}

impl AgentRowsView {
    /// Rows taken within `max_height`, 0 when there is nothing to show.
    pub fn desired_height(&mut self, props: &AgentRowsProps, max_height: u16) -> u16 {
        self.sync(props);
        u16::try_from(self.lines(max_height).len()).unwrap_or(u16::MAX)
    }

    /// Draws the rows fitted to `area`.
    pub fn draw(&mut self, props: &AgentRowsProps, area: Rect, frame: &mut Frame) {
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
    fn activity(&mut self, id: Uuid, session: &Excerpt, width: u16) -> String {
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
                    verbosity: Verbosity::Normal,
                    // A preview line shows the message, not how it waits.
                    last_queued: None,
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
    /// cursor's row in view, or the Viewed Agent's without a cursor, and a "+N more" line for the rest.
    pub fn lines(&self, height: u16) -> Vec<Line<'static>> {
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
            .shown_at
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn rendered_for_test(&self, id: Uuid) -> Option<Arc<RenderedSession>> {
        self.caches
            .get(&id)?
            .rendered
            .as_ref()
            .map(|(_, rendered)| Arc::clone(rendered))
    }
}

/// The mark of `row`.
fn mark(row: ListCursor, props: &AgentRowsProps) -> Mark {
    if props.cursor == Some(row) {
        Mark::Cursor
    } else if ListCursor::on(props.viewed) == row {
        Mark::Viewed
    } else {
        Mark::Other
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
        let shown = props.cursor.unwrap_or(ListCursor::on(props.viewed));
        let mut shown_at = None;
        for row in &props.rows {
            let name = one_line(&row.definition);
            let identity =
                Style::default().fg(identity_color(&row.definition, row.color, &props.theme));
            let (marker_style, activity) = match &row.outcome {
                None if let Some(wait) = &row.wait => (identity, Activity::Latest(wait.clone())),
                None => {
                    let latest = row.session.as_ref().map_or_else(String::new, |session| {
                        self.activity(row.id, session, props.width.max(1))
                    });
                    // Until it has said anything, the row says what it was asked.
                    let latest = if latest.is_empty() {
                        row.label.clone()
                    } else {
                        latest
                    };
                    (identity, Activity::Latest(one_line(&latest)))
                }
                Some(outcome) => (
                    outcome.style(&props.theme),
                    Activity::Ended(outcome.clone()),
                ),
            };
            let at = ListCursor::Child(row.id);
            if shown == at {
                shown_at = Some(entries.len() + 1);
            }
            entries.push(Entry {
                mark: mark(at, props),
                marker_style,
                name,
                name_style: identity,
                activity,
                progress: row.progress,
            });
        }
        if !entries.is_empty() {
            if shown == ListCursor::Main {
                shown_at = Some(0);
            }
            entries.insert(
                0,
                Entry {
                    mark: mark(ListCursor::Main, props),
                    marker_style: Style::default(),
                    name: "main".to_string(),
                    name_style: Style::default(),
                    activity: Activity::Latest(String::new()),
                    progress: props.main,
                },
            );
        }
        self.lines = fit(&entries, usize::from(props.width), &props.theme);
        self.shown_at = shown_at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::Session;
    use miso_core::types::{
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
                    definition: s.delegation().unwrap().definition.clone(),
                    label: s.delegation().unwrap().label.clone(),
                    color: s.delegation().unwrap().color,
                    session: Some(s.clone().into()),
                    outcome: s
                        .delegation()
                        .and_then(|d| d.outcome())
                        .map(OutcomeKind::from),
                    progress: None,
                    wait: None,
                })
                .collect(),
            viewed,
            cursor: None,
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
    fn the_cursor_replaces_the_dot_on_the_viewed_row() {
        let (a, b) = (child("alpha", None), child("beta", None));
        let mut view = AgentRowsView::default();
        view.sync(
            &props(&[a.clone(), b.clone()], Some(b.id()))
                .with_cursor(Some(ListCursor::Child(b.id()))),
        );
        let rows = text(view.lines(10));
        assert!(rows[0].starts_with("○ main"), "{rows:?}");
        assert!(rows[1].starts_with("○ alpha"), "{rows:?}");
        assert!(rows[2].starts_with("❯ beta"), "{rows:?}");
        view.sync(&props(&[a, b], None).with_cursor(Some(ListCursor::Main)));
        let on_main = text(view.lines(10));
        assert!(on_main[0].starts_with("❯ main"), "{on_main:?}");
        assert!(on_main[1].starts_with("○ alpha"), "{on_main:?}");
    }

    #[test]
    fn the_cursor_on_another_row_leaves_the_dot_on_the_viewed_one_and_stays_shown() {
        let children: Vec<_> = (0..5).map(|i| child(&format!("agent{i}"), None)).collect();
        let mut view = AgentRowsView::default();
        let on_last = Some(ListCursor::Child(children[4].id()));
        view.sync(&props(&children, Some(children[0].id())).with_cursor(on_last));
        let rows = text(view.lines(10));
        assert!(rows[1].starts_with("● agent0"), "{rows:?}");
        assert!(rows[5].starts_with("❯ agent4"), "{rows:?}");
        let cut = text(view.lines(3));
        assert!(cut[1].starts_with("❯ agent4"), "{cut:?}");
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
            .set_error(miso_core::protocol::AgentError::Other("boom".into()));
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

    /// The row of a failed child and its Delegated Result line, both at `width`.
    fn failed_lines(error: &str, width: u16) -> (String, String) {
        let outcome = RunOutcome::Failed {
            error: error.into(),
            incomplete_response: "partial".into(),
        };
        let mut view = AgentRowsView::default();
        let mut p = props(&[child("worker", Some(outcome.clone()))], None);
        p.width = width;
        view.sync(&p);
        let attribution = miso_core::types::ResultAttribution {
            child_session_id: Uuid::nil(),
            definition: "worker".into(),
            color: None,
            label: "label".into(),
            assignment_number: 0,
            outcome,
            delivery: miso_core::types::ResultDeliveryState::Accepted,
        };
        let result = crate::agent_header::final_line(&attribution, &p.theme, width).rows(width);
        assert!(result.iter().all(|line| line.width() <= usize::from(width)));
        assert_eq!(result.len(), 1, "{result:?}");
        let row = view.lines(10)[1].to_string();
        (row, result[0].to_string().trim_end().to_string())
    }

    #[test]
    fn a_failed_child_says_why_in_the_same_words_on_its_row_and_result_line() {
        let (row, result) = failed_lines("API error: 500 boom", 80);
        assert!(row.ends_with("  failed · API error: 500 boom"), "{row:?}");
        assert!(
            result.ends_with(" · failed · API error: 500 boom"),
            "{result:?}"
        );
    }

    #[test]
    fn a_narrow_line_cuts_the_reason_and_keeps_failed_whole() {
        let error = "API error: the upstream provider gave up";
        let (row, result) = failed_lines(error, 40);
        for line in [&row, &result] {
            let (_, reason) = line.split_once("failed · ").expect(line);
            assert!(error.starts_with(reason) && reason.len() >= 8, "{line:?}");
            assert!(reason.len() < error.len(), "{line:?}");
        }
        // Too little room for a piece of the reason, so none of it is drawn.
        let (row, _) = failed_lines(error, 22);
        assert!(row.ends_with("  failed"), "{row:?}");
        let (_, result) = failed_lines(error, 28);
        assert!(result.ends_with(" · failed"), "{result:?}");
        for width in 1..40 {
            failed_lines(error, width);
        }
        // Wide characters are cut by the cells they take.
        let (row, result) = failed_lines(&"失敗".repeat(20), 40);
        assert!(row.contains("failed · 失敗") && result.contains("failed · 失敗"));
        assert!(Span::raw(row).width() <= 40);
    }

    #[test]
    fn the_reason_is_the_first_line_that_says_something() {
        let (row, result) = failed_lines("\n \u{1b}[31m\n\tfirst\u{7} line\r\nsecond", 80);
        for line in [&row, &result] {
            assert!(line.ends_with("failed · first line"), "{line:?}");
        }
        let (row, result) = failed_lines(" \n\n", 80);
        for line in [&row, &result] {
            assert!(line.ends_with("failed"), "{line:?}");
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
