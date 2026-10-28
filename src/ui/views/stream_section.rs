//! The Stream Section: the live tail of the stream, and the commit of stable lines to scrollback.
//!
//! [`StreamSection`] owns the planning: it renders the Session, inserts each newly stable line into
//! scrollback exactly once, and keeps the lines still live. [`StreamSectionView`] draws the tail of those
//! live lines from typed props and never plans or commits.

use crate::agent::shell::ShellOutputChunk;
use crate::agent::types::{DelegationMetadata, Item, ItemId, Session, ToolItemStatus, Turn};
use crate::identity::{Same, same_map, same_vec_by};
use crate::ui::component::View;
use crate::ui::realm::projection::{
    CommitBoundary, RenderedSession, TurnRenderCache, committed_prefix_line_count,
    plan_line_commit, render_session_cached, visible_tail,
};
use crate::ui::theme::UiTheme;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Text},
    widgets::Paragraph,
};
use std::io;
use std::sync::Arc;

/// The live output of every running tool, derived from the progress the Agent published.
fn live_shell_output(
    session: &Session,
) -> std::collections::HashMap<ItemId, Vec<ShellOutputChunk>> {
    let progress = session.live().tool_progress();
    if progress.is_empty() {
        return Default::default();
    }
    session
        .turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant.items()),
            _ => None,
        })
        .flatten()
        .filter_map(|item| match &**item {
            Item::Tool(tool) if tool.status() == ToolItemStatus::Running => {
                let progress = progress.get(&tool.id())?;
                let chunks = (tool.name() == "shell")
                    .then(|| {
                        progress
                            .data
                            .as_ref()
                            .and_then(|data| data.get("chunks"))
                            .and_then(|value| serde_json::from_value(value.clone()).ok())
                    })
                    .flatten()
                    .unwrap_or_else(|| vec![ShellOutputChunk::Stdout(progress.text.clone())]);
                Some((tool.id(), chunks))
            }
            _ => None,
        })
        .collect()
}

/// Where the last scrollback commit ended and the width it was measured at. Re-measured against the
/// live Session when the width changes.
struct CommittedBoundary {
    boundary: Option<CommitBoundary>,
    width: u16,
}

/// What a sync needs besides the Session.
pub(crate) struct SyncInputs<'a> {
    pub session: &'a Session,
    pub theme: &'a UiTheme,
    pub width: u16,
    /// The animation tick, or 0 when nothing on screen animates.
    pub thinking_tick: usize,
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
        }
    }

    fn matches(&self, inputs: &SyncInputs) -> bool {
        let session = inputs.session;
        self.width == inputs.width
            && self.thinking_tick == inputs.thinking_tick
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
}

impl StreamSection {
    /// Forget everything: a different Session starts a different stream section.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub(crate) fn rendered(&self) -> &Arc<RenderedSession> {
        &self.rendered
    }

    /// How many leading lines are already in scrollback.
    #[cfg(test)]
    pub(crate) fn committed_line_cursor(&self) -> usize {
        self.committed_line_cursor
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
        if self.memo.as_ref().is_some_and(|memo| memo.matches(inputs)) {
            return;
        }
        let SyncInputs {
            session,
            theme,
            width,
            thinking_tick,
        } = *inputs;
        let rendered = Arc::new(render_session_cached(
            session,
            theme,
            width,
            thinking_tick,
            &live_shell_output(session),
            true,
            &mut self.cache,
        ));
        if let Some(committed) = &self.committed_boundary
            && committed.width != width
        {
            // Recompute the same committed logical prefix at the new width;
            // old physical line counts would duplicate history after resize.
            self.committed_line_cursor = committed_prefix_line_count(
                session,
                committed.boundary.as_ref(),
                theme,
                width,
                thinking_tick,
            )
            .unwrap_or_else(|| {
                tracing::warn!("committed boundary missing from the live session");
                rendered.stable_line_count
            });
        }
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
                    width,
                });
            } else if let Some(committed) = self.committed_boundary.as_mut() {
                committed.width = width;
            }
            self.committed_line_cursor = plan.next_committed_line_count;
        }
        self.rendered = rendered;
        // A failed insert is not memoised, so the next sync retries it.
        self.memo = inserted.then(|| Memo::of(inputs));
    }

    /// Commit every stable line of `rendered` not yet in scrollback, for the final flush before exit.
    pub(crate) fn flush_stable(
        &mut self,
        rendered: &RenderedSession,
        insert: impl FnOnce(Vec<Line<'static>>) -> io::Result<()>,
    ) {
        let flush_until = rendered.stable_line_count.min(rendered.len());
        let committed = self.committed_line_cursor.min(flush_until);
        if committed >= flush_until {
            return;
        }
        if let Err(error) = insert(rendered.range(committed..flush_until)) {
            tracing::warn!(%error, "failed to flush stable output into terminal history");
            return;
        }
        self.committed_line_cursor = flush_until;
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

/// Draws the live tail that fits its area. The commit does not depend on the area: lines the area
/// hides stay uncommitted.
#[derive(Default)]
pub(crate) struct StreamSectionView {
    props: Option<StreamProps>,
}

impl View for StreamSectionView {
    type Props = StreamProps;

    fn update(&mut self, props: &StreamProps) {
        self.props = Some(props.clone());
    }

    fn render(&mut self, area: Rect, frame: &mut Frame) {
        let Some(props) = &self.props else {
            return;
        };
        let tail = visible_tail(&props.rendered, props.committed_line_cursor, area.height);
        frame.render_widget(
            Paragraph::new(Text::from(tail)).style(props.theme.primary_bold),
            area,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::component::Component;
    use ratatui::{Terminal, backend::TestBackend};

    fn rendered(count: usize, stable: usize) -> Arc<RenderedSession> {
        let lines = (0..count)
            .map(|n| Line::from(format!("line {n}")))
            .collect();
        let mut rendered = RenderedSession::from_lines(lines);
        rendered.stable_line_count = stable;
        Arc::new(rendered)
    }

    fn draw(rendered: Arc<RenderedSession>, cursor: usize, height: u16) -> Vec<String> {
        let mut component = Component::new(StreamSectionView::default());
        component.set_props(StreamProps {
            rendered,
            committed_line_cursor: cursor,
            theme: crate::ui::theme::default_theme(),
        });
        let mut terminal = Terminal::new(TestBackend::new(20, height)).unwrap();
        terminal
            .draw(|frame| component.draw(frame.area(), frame))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..20)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn an_empty_stream_section_draws_blank_rows() {
        assert_eq!(draw(rendered(0, 0), 0, 2), ["", ""]);
        assert_eq!(draw(rendered(0, 0), 0, 4), ["", "", "", ""]);
    }

    #[test]
    fn a_streaming_stream_section_shows_the_last_lines_that_fit() {
        assert_eq!(draw(rendered(3, 0), 0, 2), ["line 1", "line 2"]);
        assert_eq!(
            draw(rendered(3, 0), 0, 4),
            ["line 0", "line 1", "line 2", ""]
        );
    }

    #[test]
    fn committed_lines_are_not_drawn_again() {
        assert_eq!(draw(rendered(5, 3), 3, 2), ["line 3", "line 4"]);
        assert_eq!(draw(rendered(5, 3), 3, 4), ["line 3", "line 4", "", ""]);
    }

    #[test]
    fn props_are_the_same_only_for_the_same_rendering_cursor_and_theme() {
        let base = StreamProps {
            rendered: rendered(2, 0),
            committed_line_cursor: 0,
            theme: crate::ui::theme::default_theme(),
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
            theme: crate::ui::theme::resolve("dracula"),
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
        }
    }

    /// The plan is rebuilt only when what shapes it changes: width, theme, tick or the Session.
    /// Screen height is not an input at all.
    #[test]
    fn sync_replans_only_when_width_theme_tick_or_session_change() {
        let theme = crate::ui::theme::default_theme();
        let mut session = Session::default();
        session
            .create_pending_user_turn(crate::agent::types::UserMessage::new("hello"))
            .unwrap();
        let mut section = StreamSection::default();
        let other_theme = crate::ui::theme::catppuccin_theme();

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

    fn draw_buffer(props: StreamProps) -> ratatui::buffer::Buffer {
        let mut component = Component::new(StreamSectionView::default());
        component.set_props(props);
        let mut terminal = Terminal::new(TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| component.draw(frame.area(), frame))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn props_of(lines: Vec<Line<'static>>, theme: UiTheme) -> StreamProps {
        StreamProps {
            rendered: Arc::new(RenderedSession::from_lines(lines)),
            committed_line_cursor: 0,
            theme,
        }
    }

    fn assert_is_primary_bold(cell: &ratatui::buffer::Cell, theme: &UiTheme) {
        assert_eq!(
            cell.fg,
            theme
                .primary_bold
                .fg
                .unwrap_or(ratatui::style::Color::Reset)
        );
        assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
    }

    #[test]
    fn a_styled_span_keeps_its_style() {
        let style = ratatui::style::Style::default().fg(ratatui::style::Color::Red);
        let buffer = draw_buffer(props_of(
            vec![Line::from(vec![
                ratatui::text::Span::styled("ab", style),
                ratatui::text::Span::raw("cd"),
            ])],
            crate::ui::theme::default_theme(),
        ));
        assert_eq!(buffer[(0, 0)].fg, ratatui::style::Color::Red);
        assert_eq!(buffer[(1, 0)].fg, ratatui::style::Color::Red);
    }

    #[test]
    fn an_unstyled_cell_has_the_primary_bold_style() {
        let theme = crate::ui::theme::default_theme();
        let buffer = draw_buffer(props_of(vec![Line::from("plain")], theme.clone()));
        assert_is_primary_bold(&buffer[(0, 0)], &theme);
    }

    #[test]
    fn a_theme_change_in_the_props_restyles() {
        let before = crate::ui::theme::default_theme();
        let after = crate::ui::theme::dracula_theme();
        assert_ne!(before.primary_bold, after.primary_bold);
        let lines = vec![Line::from("plain")];
        let first = draw_buffer(props_of(lines.clone(), before.clone()));
        let second = draw_buffer(props_of(lines, after.clone()));
        assert_is_primary_bold(&first[(0, 0)], &before);
        assert_is_primary_bold(&second[(0, 0)], &after);
        assert_ne!(first[(0, 0)].fg, second[(0, 0)].fg);
    }
}
