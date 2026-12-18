//! The inspector: one child's whole transcript, drawn from a requested first row. The prompt is
//! its first message, so it has no title.
//!
//! [`InspectorProps`] carries the viewed child's Session and the UI state that frames it;
//! [`InspectorView`] projects the transcript at most once per change.

use super::tool_progress::tool_progress_output;
use crate::agent::types::Session;
use crate::identity::Same;
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::{OutcomeKind, session_needs_tick_reprojection};
use crate::ui::views::projection::{
    RenderContext, RenderedSession, TurnRenderCache, Verbosity, render_session_cached,
};
use crate::ui::views::text::sanitize_terminal_text;
use ratatui::{Frame, layout::Rect, text::Line, widgets::Paragraph};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct InspectorProps {
    /// The viewed child, or `None` when the root does not list it.
    pub child: Option<Session>,
    /// How the child's run ended: the outcome the root delivered, else the child's own.
    pub outcome: Option<OutcomeKind>,
    pub width: u16,
    /// Zero unless the child is still running; the transcript is keyed on the tick only when it
    /// has a running reasoning item.
    pub tick: usize,
    pub theme: UiTheme,
    pub verbosity: Verbosity,
}

impl Same for InspectorProps {
    fn same(&self, other: &Self) -> bool {
        let same_child = match (&self.child, &other.child) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        same_child
            && self.outcome == other.outcome
            && self.width == other.width
            && self.tick == other.tick
            && self.theme == other.theme
            && self.verbosity == other.verbosity
    }
}

#[derive(Default)]
pub(crate) struct InspectorView {
    error: Option<Line<'static>>,
    rendered: Option<Arc<RenderedSession>>,
    /// What `rendered` was projected from.
    projected: Option<(Session, u16, usize, Verbosity)>,
    turns: TurnRenderCache,
    theme: UiTheme,
    /// The props `update` last absorbed, so equal props skip it.
    last: Option<InspectorProps>,
}

impl InspectorView {
    /// Lines the transcript (and the error under it) fills, whatever the window.
    pub(crate) fn total(&self) -> usize {
        self.rendered.as_ref().map_or(0, |rendered| rendered.len())
            + usize::from(self.error.is_some())
    }

    /// The greatest first row that still fills a window `height` tall.
    pub(crate) fn max_scroll(&self, height: u16) -> usize {
        self.total().saturating_sub(usize::from(height))
    }

    /// Absorbs `props` unless they are `Same` as the last ones. Returns whether `update` ran.
    pub(crate) fn apply_props(&mut self, props: InspectorProps) -> bool {
        if self.last.as_ref().is_some_and(|last| props.same(last)) {
            return false;
        }
        self.update(&props);
        self.last = Some(props);
        true
    }

    #[cfg(test)]
    pub(super) fn rendered_for_test(&self) -> Option<Arc<RenderedSession>> {
        self.rendered.clone()
    }
}

impl InspectorView {
    fn update(&mut self, props: &InspectorProps) {
        if self.theme != props.theme {
            self.turns = TurnRenderCache::default();
            self.projected = None;
            self.theme = props.theme.clone();
        }
        self.error = props
            .child
            .as_ref()
            .and_then(|child| child.live().error())
            .map(|error| Line::from(sanitize_terminal_text(&error.to_string())));
        let Some(child) = &props.child else {
            self.rendered = None;
            self.projected = None;
            return;
        };
        let tick = if session_needs_tick_reprojection(child) {
            props.tick
        } else {
            0
        };
        let unchanged =
            self.projected
                .as_ref()
                .is_some_and(|(session, width, last_tick, verbosity)| {
                    session.same(child)
                        && (*width, *last_tick, *verbosity) == (props.width, tick, props.verbosity)
                });
        if !unchanged {
            self.rendered = Some(Arc::new(render_session_cached(
                child,
                RenderContext {
                    theme: &props.theme,
                    width: props.width,
                    thinking_tick: tick,
                    verbosity: props.verbosity,
                },
                &tool_progress_output(child, None),
                true,
                &mut self.turns,
            )));
            self.projected = Some((child.clone(), props.width, tick, props.verbosity));
        }
    }

    /// Draws the transcript from row `scroll` over the whole `area`, then the child's error if the
    /// window reaches it. `scroll` is clamped for this draw only; the component that owns it
    /// clamps its own copy.
    pub(crate) fn draw(&mut self, scroll: usize, area: Rect, frame: &mut Frame) {
        if area.height == 0 {
            return;
        }
        let body_height = usize::from(area.height);
        let total = self.total();
        let scroll = scroll.min(self.max_scroll(area.height));
        let end = (scroll + body_height).min(total);
        let rendered_len = self.rendered.as_ref().map_or(0, |rendered| rendered.len());
        let mut body = self
            .rendered
            .as_ref()
            .map(|rendered| rendered.range(scroll..end))
            .unwrap_or_default();
        if end > rendered_len && scroll <= rendered_len {
            body.extend(self.error.clone());
        }
        frame.render_widget(Paragraph::new(body), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Session,
    };
    use ratatui::{Terminal, backend::TestBackend};
    use uuid::Uuid;

    fn child() -> Session {
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn".into(),
                "reviewer".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                "reviewer label".into(),
            ),
        )
    }

    fn props(child: Option<Session>) -> InspectorProps {
        InspectorProps {
            child,
            outcome: None,
            width: 40,
            tick: 0,
            theme: UiTheme::default(),
            verbosity: Verbosity::Verbose,
        }
    }

    fn rows(view: &mut InspectorView, scroll: usize, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(40, height)).unwrap();
        terminal
            .draw(|frame| view.draw(scroll, frame.area(), frame))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..40)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn an_unlisted_child_shows_nothing() {
        let mut view = InspectorView::default();
        view.apply_props(props(None));
        assert!(rows(&mut view, 0, 4).iter().all(String::is_empty));
    }

    #[test]
    fn a_child_fills_the_window_with_its_transcript_and_error_and_clamps_the_scroll() {
        let mut session = child();
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()));
        let mut view = InspectorView::default();
        view.apply_props(props(Some(session)));
        let shown = rows(&mut view, usize::MAX, 6);
        assert!(shown.iter().any(|row| row.contains("boom")), "{shown:?}");
        assert!(
            shown[0].starts_with("> Assignment"),
            "the prompt is the first row, with no title above it: {shown:?}"
        );
        assert!(
            view.max_scroll(2) + 2 == view.total(),
            "the window is the whole height"
        );
    }

    #[test]
    fn an_idle_tick_does_not_reproject_the_transcript() {
        let running = child();
        let mut view = InspectorView::default();
        view.apply_props(props(Some(running.clone())));
        let first = view.rendered_for_test().unwrap();

        let mut later = props(Some(running));
        later.tick = 2;
        view.apply_props(later);
        let second = view.rendered_for_test().unwrap();

        assert!(Arc::ptr_eq(&first, &second), "idle tick must not reproject");
    }

    #[test]
    fn drawing_twice_with_equal_props_gives_the_same_buffer_and_reprojects_nothing() {
        let running = child();
        let mut view = InspectorView::default();
        assert!(view.apply_props(props(Some(running.clone()))));
        let first_rows = rows(&mut view, 0, 6);
        let first = view.rendered_for_test().unwrap();

        assert!(
            !view.apply_props(props(Some(running))),
            "equal props are skipped"
        );

        assert_eq!(rows(&mut view, 0, 6), first_rows);
        assert!(Arc::ptr_eq(&first, &view.rendered_for_test().unwrap()));
    }
}
