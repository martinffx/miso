//! The agent blocks: a header and the last few lines of each child still running or awaiting
//! delivery, within the rows the layout can spare.
//!
//! [`AgentBlocksProps`] carries the Session's children and the UI state that selects them;
//! [`AgentBlocksView`] projects each child's transcript at most once per change and keeps only its
//! tail.

use super::tool_progress::tool_progress_output;
use crate::agent::types::{RunOutcome, Session};
use crate::identity::{Same, same_vec_by};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{
    header, last_non_blank_lines, session_needs_tick_reprojection,
};
use crate::ui::views::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
    split_and_wrap_lines,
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

/// Tail rows shown per child at most.
const TAIL_ROWS: usize = 3;

#[derive(Debug, Clone)]
pub(crate) struct AgentBlocksProps {
    /// `live.children`, in launch order.
    pub children: imbl::Vector<(Uuid, Session)>,
    /// Running children the user hid.
    pub hidden: imbl::HashSet<Uuid>,
    /// Children whose result already landed in the root's turns, or that were first seen already
    /// settled.
    pub delivered: imbl::HashSet<Uuid>,
    pub width: u16,
    /// Zero unless some child is still running, so idle ticks change nothing.
    pub tick: usize,
    pub theme: UiTheme,
}

impl AgentBlocksProps {
    /// The props for the root's `children` with the facts that select them. `tick` is passed on
    /// only while some child still runs.
    pub(crate) fn new(
        children: imbl::Vector<(Uuid, Session)>,
        hidden: imbl::HashSet<Uuid>,
        delivered: imbl::HashSet<Uuid>,
        tick: usize,
        width: u16,
        theme: &UiTheme,
    ) -> Self {
        let running = children
            .iter()
            .any(|(_, session)| session.delegation().is_some_and(|d| d.outcome().is_none()));
        Self {
            children,
            hidden,
            delivered,
            width,
            tick: if running { tick } else { 0 },
            theme: theme.clone(),
        }
    }
}

fn same_set(a: &imbl::HashSet<Uuid>, b: &imbl::HashSet<Uuid>) -> bool {
    a.ptr_eq(b) || a == b
}

impl Same for AgentBlocksProps {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.children, &other.children, |(id, a), (other_id, b)| {
            id == other_id && a.same(b)
        }) && same_set(&self.hidden, &other.hidden)
            && same_set(&self.delivered, &other.delivered)
            && self.width == other.width
            && self.tick == other.tick
            && self.theme == other.theme
    }
}

struct Block {
    header: Line<'static>,
    tail: Vec<Line<'static>>,
}

/// One child's projection, reused while its Session is the same one.
struct ChildCache {
    session: Session,
    turns: TurnRenderCache,
    rendered: Option<(u16, usize, Arc<RenderedSession>)>,
}

#[derive(Default)]
pub(crate) struct AgentBlocksView {
    blocks: Vec<Block>,
    caches: HashMap<Uuid, ChildCache>,
    theme: UiTheme,
    width: u16,
    /// The props the blocks were last built from; equal props rebuild nothing.
    props: Option<AgentBlocksProps>,
}

impl AgentBlocksView {
    /// Rows the blocks take within `max_height`, 0 when there is nothing to show.
    pub(crate) fn desired_height(&mut self, props: &AgentBlocksProps, max_height: u16) -> u16 {
        self.sync(props);
        u16::try_from(self.lines(max_height).len()).unwrap_or(u16::MAX)
    }

    /// Draws the blocks fitted to `area`.
    pub(crate) fn draw(&mut self, props: &AgentBlocksProps, area: Rect, frame: &mut Frame) {
        self.sync(props);
        frame.render_widget(Paragraph::new(self.lines(area.height)), area);
    }

    /// Rebuilds the blocks when `props` are not the ones they were built from.
    fn sync(&mut self, props: &AgentBlocksProps) {
        if self.props.as_ref().is_some_and(|last| props.same(last)) {
            return;
        }
        self.rebuild(props);
        self.props = Some(props.clone());
    }

    /// The last non-blank lines of the child's transcript at `width`, projected only when the
    /// child, the width or the thinking tick changed.
    fn running_tail(
        &mut self,
        id: Uuid,
        session: &Session,
        width: u16,
        tick: usize,
    ) -> Vec<Line<'static>> {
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
                    // A running child's tail shows its recent call headers, not their bodies.
                    verbosity: Verbosity::Quiet,
                },
                &tool_progress_output(session),
                false,
                &mut cache.turns,
            );
            cache.rendered = Some((width, tick, Arc::new(rendered)));
        }
        cache
            .rendered
            .as_ref()
            .map(|(_, _, rendered)| last_non_blank_lines(rendered, TAIL_ROWS))
            .unwrap_or_default()
    }

    /// The blocks fitted to `height` rows: one header per child, the scarce tail rows shared out
    /// evenly, and a "+N more agents" row when the headers alone do not fit.
    pub(crate) fn lines(&self, height: u16) -> Vec<Line<'static>> {
        if height == 0 || self.width == 0 {
            return Vec::new();
        }
        let count = self.blocks.len();
        let max_height = usize::from(height);
        let visible = if count > max_height {
            max_height.saturating_sub(1)
        } else {
            count
        };
        let overflow = usize::from(visible < count);
        let mut allocation = vec![0; visible];
        let mut remaining = max_height.saturating_sub(visible + overflow);
        for level in 0..TAIL_ROWS {
            for (block, allocated) in self.blocks.iter().zip(&mut allocation) {
                if remaining > 0 && block.tail.len() > level {
                    *allocated += 1;
                    remaining -= 1;
                }
            }
        }
        let mut lines = Vec::new();
        for (block, allocated) in self.blocks.iter().zip(allocation) {
            lines.push(block.header.clone());
            let skip = block.tail.len().saturating_sub(allocated);
            lines.extend(block.tail.iter().skip(skip).cloned().map(|mut line| {
                line.spans.insert(0, Span::raw("    "));
                line
            }));
        }
        if overflow > 0 {
            lines.push(Line::from(Span::styled(
                format!("+{} more agents", count - visible),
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

impl AgentBlocksView {
    fn rebuild(&mut self, props: &AgentBlocksProps) {
        if self.theme != props.theme {
            self.caches.clear();
            self.theme = props.theme.clone();
        }
        self.width = props.width;
        let known: HashSet<Uuid> = props.children.iter().map(|(id, _)| *id).collect();
        self.caches.retain(|id, _| known.contains(id));
        let render_width = props.width.saturating_sub(4).max(1);
        let mut blocks = Vec::new();
        for (owner, session) in &props.children {
            // A block is for a delegated session listed under its own id.
            let Some(delegation) = session.delegation() else {
                continue;
            };
            if session.id() != *owner
                || props.hidden.contains(owner)
                || props.delivered.contains(owner)
            {
                continue;
            }
            let tail = match delegation.outcome() {
                Some(outcome) => outcome_tail(outcome, render_width),
                None => self.running_tail(*owner, session, render_width, props.tick),
            };
            blocks.push(Block {
                header: header(
                    &delegation.definition,
                    delegation.color,
                    &delegation.label,
                    delegation.outcome(),
                    &props.theme,
                    props.tick,
                    props.width,
                ),
                tail,
            });
        }
        self.blocks = blocks;
    }
}

fn outcome_tail(outcome: &RunOutcome, width: u16) -> Vec<Line<'static>> {
    let mut lines: Vec<_> = split_and_wrap_lines(outcome.response(), usize::from(width))
        .into_iter()
        .map(Line::from)
        .filter(|line: &Line<'static>| !line.to_string().trim().is_empty())
        .collect();
    lines.drain(..lines.len().saturating_sub(TAIL_ROWS));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Session,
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

    fn props(children: &[Session]) -> AgentBlocksProps {
        AgentBlocksProps {
            children: children.iter().map(|s| (s.id(), s.clone())).collect(),
            hidden: imbl::HashSet::new(),
            delivered: imbl::HashSet::new(),
            width: 40,
            tick: 0,
            theme: UiTheme::default(),
        }
    }

    fn text(lines: Vec<Line<'static>>) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[test]
    fn running_children_show_a_header_each_in_listing_order_and_skip_hidden() {
        let (a, b, c) = (
            child("alpha", None),
            child("beta", None),
            child("gamma", None),
        );
        let mut component = AgentBlocksView::default();
        let mut p = props(&[b.clone(), a, c.clone()]);
        p.hidden.insert(c.id());
        component.sync(&p);
        let rows = text(component.lines(10));
        assert_eq!(rows.len(), 2);
        assert!(rows[0].contains("beta label") && rows[1].contains("alpha label"));
        assert_eq!(component.desired_height(&p, 10), 2);
        assert_eq!(component.desired_height(&p, 0), 0);
    }

    #[test]
    fn a_child_awaiting_delivery_shows_the_end_of_its_response_until_delivered() {
        let response = "one\ntwo\nthree\nfour";
        let done = child(
            "worker",
            Some(RunOutcome::Completed {
                response: response.into(),
            }),
        );
        let mut component = AgentBlocksView::default();
        let mut p = props(std::slice::from_ref(&done));
        component.sync(&p.clone());
        let rows = text(component.lines(10));
        assert!(rows[0].contains("worker label") && rows[0].contains("completed"));
        assert_eq!(rows[1..], ["    two", "    three", "    four"]);

        p.delivered.insert(done.id());
        component.sync(&p);
        assert!(component.lines(10).is_empty());
    }

    #[test]
    fn children_beyond_the_rows_collapse_into_a_more_row() {
        let children: Vec<_> = (0..4).map(|i| child(&format!("agent{i}"), None)).collect();
        let mut component = AgentBlocksView::default();
        component.sync(&props(&children));
        let rows = text(component.lines(3));
        assert_eq!(rows.len(), 3);
        assert!(rows[0].contains("agent0") && rows[1].contains("agent1"));
        assert_eq!(rows[2], "+2 more agents");
    }

    #[test]
    fn an_unchanged_child_keeps_its_projection_and_a_new_version_replaces_it() {
        let running = child("alpha", None);
        let mut component = AgentBlocksView::default();
        component.sync(&props(std::slice::from_ref(&running)));
        let first = component.rendered_for_test(running.id()).unwrap();

        let mut p = props(std::slice::from_ref(&running));
        p.tick = 5;
        component.sync(&p);
        let second = component.rendered_for_test(running.id()).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "idle tick must not reproject");

        let mut changed = running.clone();
        changed
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()));
        component.sync(&props(&[changed]));
        let third = component.rendered_for_test(running.id()).unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
    }

    #[test]
    fn each_outcome_names_itself_in_its_own_colour() {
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
            let mut component = AgentBlocksView::default();
            component.sync(&props(&[child("worker", Some(outcome))]));
            let lines = component.lines(10);
            assert!(lines[0].to_string().contains(label), "{label}: {lines:?}");
            assert_eq!(lines[0].spans[0].style.fg, colour, "{label}");
        }
    }

    #[test]
    fn short_screens_shrink_the_tails_before_the_headers_and_then_fold_the_headers() {
        use crate::agent::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
        let streaming = |name: &str| {
            let mut session = child(name, None);
            session
                .turns_mut_for_test()
                .push(Turn::Assistant(AssistantTurn::for_test(
                    TurnStatus::Streaming,
                    chrono::Utc::now(),
                    vec![Item::Response(ResponseItem::for_test("one\ntwo\nthree"))],
                )));
            session
        };
        let children = [streaming("First"), streaming("Second"), streaming("Third")];
        let mut component = AgentBlocksView::default();
        component.sync(&props(&children));

        let full = component.lines(12);
        assert_eq!(full.len(), 12);

        // Six rows: every header stays and each keeps only the last line of its tail.
        let short = text(component.lines(6));
        assert_eq!(short.len(), 6);
        assert_eq!(short.iter().filter(|row| row.contains("label")).count(), 3);
        assert_eq!(short.iter().filter(|row| row.trim() == "three").count(), 3);

        // Two rows: the first header and a row counting the agents left out.
        let tiny = component.lines(2);
        assert_eq!(tiny.len(), 2);
        assert_eq!(tiny[0], full[0]);
        assert_eq!(tiny[1].to_string(), "+2 more agents");
    }

    #[test]
    fn a_running_childs_tail_shows_its_recent_call_headers_not_their_output() {
        use crate::agent::types::{
            AssistantTurn, Item, ToolItem, ToolItemStatus, Turn, TurnStatus, fixture_tool_result,
        };
        let mut session = child("worker", None);
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::Utc::now(),
                ["one", "two"]
                    .iter()
                    .map(|path| {
                        Item::Tool(ToolItem::fixture(
                            "read",
                            format!(r#"{{"path":"{path}.rs"}}"#),
                            ToolItemStatus::Completed,
                            Some(fixture_tool_result(
                                ToolItemStatus::Completed,
                                "body one\nbody two".into(),
                            )),
                        ))
                    })
                    .collect(),
            )));
        let mut component = AgentBlocksView::default();
        component.sync(&props(&[session]));
        let rows = text(component.lines(10));
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[1].contains("read(one.rs)"), "{rows:?}");
        assert!(rows[2].contains("read(two.rs)"), "{rows:?}");
    }

    #[test]
    fn zero_width_draws_nothing() {
        let mut component = AgentBlocksView::default();
        let mut p = props(&[child("alpha", None)]);
        p.width = 0;
        component.sync(&p);
        assert!(component.lines(10).is_empty());
    }
}
