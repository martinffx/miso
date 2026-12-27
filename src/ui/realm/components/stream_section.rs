//! The Stream Component: the live tail of the stream section, the lines not yet in scrollback.
//!
//! The UI Store plans the section and commits stable lines to scrollback
//! (ADR-0009); this Component selects its live tail, draws what fits its area and keeps the tail
//! in a `Memo`.

use crate::identity::Same;
use crate::ui::components::Memo;
use crate::ui::components::StreamProps;
use crate::ui::components::projection::visible_tail;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::theme;
use crate::ui::store::{Shared, UiStore};
use ratatui::text::{Line, Text};
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// What the tail is cut from: the rendering, how much of it is in scrollback, and the rows it
/// may take.
struct TailKey {
    props: StreamProps,
    height: u16,
}

impl Same for TailKey {
    fn same(&self, other: &Self) -> bool {
        self.props.same(&other.props) && self.height == other.height
    }
}

/// The Stream Component. The commit does not depend on its area: lines the area hides stay
/// uncommitted.
pub(crate) struct Stream {
    ui: Shared<UiStore>,
    tail: Memo<TailKey, Arc<[Line<'static>]>>,
}

impl Stream {
    pub fn new(ui: Shared<UiStore>) -> Self {
        Self {
            ui,
            tail: Memo::new(),
        }
    }

    /// The tail that fits `height` rows of the section as it is now, cut only when the rendering,
    /// the Committed Line Cursor, the theme or `height` changed since the last call; an uncut
    /// tail is the same `Arc`.
    pub(crate) fn tail(&mut self, height: u16) -> Arc<[Line<'static>]> {
        let key = TailKey {
            props: self.ui.borrow().live_tail(),
            height,
        };
        Arc::clone(self.tail.get(key, |key| {
            visible_tail(
                &key.props.rendered,
                key.props.committed_line_cursor,
                key.height,
            )
            .into()
        }))
    }
}

impl Measure for Stream {
    /// The lines not yet in scrollback, which the layout reserves room for.
    fn desired_height(&mut self, _width: u16) -> u16 {
        u16::try_from(self.ui.borrow().live_line_count()).unwrap_or(u16::MAX)
    }
}

impl Component for Stream {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.ui.borrow().select(theme).primary_bold;
        let tail = self.tail(area.height).to_vec();
        frame.render_widget(Paragraph::new(Text::from(tail)).style(style), area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Stream {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::components::projection::RenderedSession;
    use crate::ui::components::theme::UiTheme;
    use crate::ui::store::ui::{ActiveTheme, UiAction};
    use ratatui::{Terminal, backend::TestBackend};

    fn rendered(count: usize, stable: usize) -> Arc<RenderedSession> {
        let lines = (0..count)
            .map(|n| Line::from(format!("line {n}")))
            .collect();
        let mut rendered = RenderedSession::from_lines(lines);
        rendered.stable_line_count = stable;
        Arc::new(rendered)
    }

    fn component(rendered: Arc<RenderedSession>, cursor: usize, theme: UiTheme) -> Stream {
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut()
            .show_stream_section_for_test(rendered, cursor);
        let mut component = Stream::new(ui);
        component.set_theme(theme);
        component
    }

    impl Stream {
        fn set_theme(&mut self, theme: UiTheme) {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::Theme(Box::new(ActiveTheme {
                    name: "test",
                    theme,
                })));
        }
    }

    fn draw_buffer(component: &mut Stream, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(20, height)).unwrap();
        terminal
            .draw(|frame| component.view(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn draw(rendered: Arc<RenderedSession>, cursor: usize, height: u16) -> Vec<String> {
        let mut component = component(
            rendered,
            cursor,
            crate::ui::components::theme::default_theme(),
        );
        let buffer = draw_buffer(&mut component, height);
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
    fn it_measures_the_lines_not_yet_in_scrollback() {
        assert_eq!(component_of(0, 0).desired_height(80), 0);
        assert_eq!(component_of(5, 0).desired_height(80), 5);
        assert_eq!(component_of(5, 3).desired_height(80), 2);
    }

    fn component_of(count: usize, cursor: usize) -> Stream {
        component(
            rendered(count, 0),
            cursor,
            crate::ui::components::theme::default_theme(),
        )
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

    fn one_line(lines: Vec<Line<'static>>, theme: UiTheme) -> Stream {
        component(Arc::new(RenderedSession::from_lines(lines)), 0, theme)
    }

    #[test]
    fn a_styled_span_keeps_its_style() {
        let style = ratatui::style::Style::default().fg(ratatui::style::Color::Red);
        let mut component = one_line(
            vec![Line::from(vec![
                ratatui::text::Span::styled("ab", style),
                ratatui::text::Span::raw("cd"),
            ])],
            crate::ui::components::theme::default_theme(),
        );
        let buffer = draw_buffer(&mut component, 1);
        assert_eq!(buffer[(0, 0)].fg, ratatui::style::Color::Red);
        assert_eq!(buffer[(1, 0)].fg, ratatui::style::Color::Red);
    }

    #[test]
    fn an_unstyled_cell_has_the_primary_bold_style() {
        let theme = crate::ui::components::theme::default_theme();
        let mut component = one_line(vec![Line::from("plain")], theme.clone());
        assert_is_primary_bold(&draw_buffer(&mut component, 1)[(0, 0)], &theme);
    }

    #[test]
    fn a_theme_change_restyles() {
        let before = crate::ui::components::theme::default_theme();
        let after = crate::ui::components::theme::dracula_theme();
        assert_ne!(before.primary_bold, after.primary_bold);
        let mut component = one_line(vec![Line::from("plain")], before.clone());
        let first = draw_buffer(&mut component, 1);
        component.set_theme(after.clone());
        let second = draw_buffer(&mut component, 1);
        assert_is_primary_bold(&first[(0, 0)], &before);
        assert_is_primary_bold(&second[(0, 0)], &after);
        assert_ne!(first[(0, 0)].fg, second[(0, 0)].fg);
    }

    fn rows(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buffer.area.height)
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
    fn the_tail_is_cut_again_only_when_the_rendering_cursor_theme_or_height_change() {
        let mut component = component(
            rendered(5, 0),
            0,
            crate::ui::components::theme::default_theme(),
        );
        let first_draw = draw_buffer(&mut component, 2);
        let first = component.tail(2);
        assert_eq!(draw_buffer(&mut component, 2), first_draw);
        assert!(
            Arc::ptr_eq(&component.tail(2), &first),
            "an unchanged frame reuses the tail"
        );

        assert_eq!(
            rows(&draw_buffer(&mut component, 3)),
            ["line 2", "line 3", "line 4"]
        );
        let taller = component.tail(3);
        assert!(
            !Arc::ptr_eq(&taller, &first),
            "a new height cuts the tail again"
        );

        component.set_theme(crate::ui::components::theme::dracula_theme());
        draw_buffer(&mut component, 3);
        let themed = component.tail(3);
        assert!(
            !Arc::ptr_eq(&themed, &taller),
            "a new theme cuts the tail again"
        );

        component
            .ui
            .borrow_mut()
            .set_committed_line_cursor_for_test(3);
        assert_eq!(
            rows(&draw_buffer(&mut component, 3)),
            ["line 3", "line 4", ""]
        );
        assert!(
            !Arc::ptr_eq(&component.tail(3), &themed),
            "a new cursor cuts the tail again"
        );
    }
}
