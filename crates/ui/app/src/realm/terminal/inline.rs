//! The inline Viewport: where it sits on the screen, and how lines leave above it into Native
//! Scrollback.

use std::io;

use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Widget};

pub(super) fn initial_viewport_area(
    screen_size: (u16, u16),
    desired_height: u16,
    cursor_y: u16,
) -> Rect {
    let height = desired_height.min(screen_size.1).max(1);
    let y = if cursor_y.saturating_add(height) > screen_size.1 {
        screen_size.1.saturating_sub(height)
    } else {
        cursor_y
    };

    Rect::new(0, y, screen_size.0, height)
}

pub(super) fn next_viewport_area(
    previous: Rect,
    screen_size: (u16, u16),
    desired_height: u16,
) -> Rect {
    let height = desired_height.min(screen_size.1).max(1);
    let width = screen_size.0;
    let mut y = previous.y.min(screen_size.1.saturating_sub(height));
    let bottom = y.saturating_add(height);
    if bottom > screen_size.1 {
        y = screen_size.1.saturating_sub(height);
    }

    Rect::new(0, y, width, height)
}

pub(super) fn stale_rows_after_shrink(previous: Rect, next: Rect) -> Option<Rect> {
    if previous.bottom() <= next.bottom() {
        return None;
    }

    Some(Rect::new(
        previous.x.min(next.x),
        next.bottom(),
        previous.width.max(next.width),
        previous.bottom().saturating_sub(next.bottom()),
    ))
}

pub(super) fn scroll_rows_for_viewport_growth(previous: Rect, next: Rect) -> u16 {
    previous.y.saturating_sub(next.y)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryInsertStep {
    PushViewportDown {
        draw_y: u16,
        draw_height: u16,
        next_viewport: Rect,
    },
    ScrollAbove {
        draw_y: u16,
        draw_height: u16,
    },
    FullHeight {
        draw_height: u16,
    },
}

fn plan_history_insert(
    mut viewport: Rect,
    screen_height: u16,
    mut height: u16,
) -> Vec<HistoryInsertStep> {
    if height == 0 {
        return Vec::new();
    }

    if viewport.height >= screen_height {
        return vec![HistoryInsertStep::FullHeight {
            draw_height: height,
        }];
    }

    let mut steps = Vec::new();

    let viewport_bottom = viewport.bottom();
    if viewport_bottom < screen_height {
        let draw_height = height.min(screen_height - viewport_bottom);
        let next_viewport = Rect::new(
            viewport.x,
            viewport.y + draw_height,
            viewport.width,
            viewport.height,
        );
        steps.push(HistoryInsertStep::PushViewportDown {
            draw_y: viewport.y,
            draw_height,
            next_viewport,
        });
        viewport = next_viewport;
        height -= draw_height;
    }

    while height > 0 {
        let draw_height = height.min(viewport.y);
        if draw_height == 0 {
            steps.push(HistoryInsertStep::FullHeight {
                draw_height: height,
            });
            break;
        }
        steps.push(HistoryInsertStep::ScrollAbove {
            draw_y: viewport.y - draw_height,
            draw_height,
        });
        height -= draw_height;
    }

    steps
}

fn io_error(error: impl std::error::Error) -> io::Error {
    io::Error::other(error.to_string())
}

fn draw_history_lines<'a, B: Backend>(
    terminal: &mut Terminal<B>,
    width: u16,
    y_offset: u16,
    lines_to_draw: u16,
    cells: &'a [Cell],
) -> io::Result<&'a [Cell]> {
    let width = usize::from(width);
    let draw_len = width.saturating_mul(usize::from(lines_to_draw));
    let (to_draw, remainder) = cells.split_at(draw_len);
    if lines_to_draw > 0 {
        let iter = to_draw.iter().enumerate().map(|(index, cell)| {
            (
                (index % width) as u16,
                y_offset + (index / width) as u16,
                cell,
            )
        });
        terminal.backend_mut().draw(iter).map_err(io_error)?;
        terminal.backend_mut().flush().map_err(io_error)?;
    }
    Ok(remainder)
}

/// Inserts `lines` above the Viewport into Native Scrollback, moving `viewport_area` as the
/// plan says. A full-height Viewport has no row above it: the lines are drawn over its top rows
/// and the whole screen scrolls up so they leave into scrollback, one screen at a time, then
/// the Viewport is cleared so this frame redraws all of it.
pub(super) fn insert_history_lines<B: Backend>(
    terminal: &mut Terminal<B>,
    viewport_area: &mut Rect,
    screen_height: u16,
    lines: Vec<Line<'static>>,
) -> io::Result<()> {
    let height = u16::try_from(lines.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "history insert exceeds terminal height type",
        )
    })?;
    let width = viewport_area.width;
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
    Paragraph::new(Text::from(lines)).render(buffer.area, &mut buffer);
    let mut remaining = buffer.content.as_slice();

    for step in plan_history_insert(*viewport_area, screen_height, height) {
        match step {
            HistoryInsertStep::PushViewportDown {
                draw_y,
                draw_height,
                next_viewport,
            } => {
                terminal
                    .backend_mut()
                    .scroll_region_down(viewport_area.y..next_viewport.bottom(), draw_height)
                    .map_err(io_error)?;
                remaining = draw_history_lines(terminal, width, draw_y, draw_height, remaining)?;
                *viewport_area = next_viewport;
                terminal.resize(*viewport_area).map_err(io_error)?;
            }
            HistoryInsertStep::ScrollAbove {
                draw_y,
                draw_height,
            } => {
                // A terminal ignores a scroll region of one row and scrolls the whole screen,
                // so a single history row above the live area scrolls with the live area's
                // first row, and the live area is then repainted.
                let one_row = viewport_area.y == 1;
                let region_end = viewport_area.y + u16::from(one_row);
                terminal
                    .backend_mut()
                    .scroll_region_up(0..region_end, draw_height)
                    .map_err(io_error)?;
                remaining = draw_history_lines(terminal, width, draw_y, draw_height, remaining)?;
                if one_row {
                    terminal.resize(*viewport_area).map_err(io_error)?;
                }
            }
            HistoryInsertStep::FullHeight { draw_height } => {
                // A terminal can report no rows (a pty before its first resize): nothing scrolls.
                if screen_height == 0 {
                    return Err(io::Error::other("the terminal reports no rows"));
                }
                let mut left = draw_height;
                while left > 0 {
                    let chunk = left.min(screen_height);
                    remaining = draw_history_lines(terminal, width, 0, chunk, remaining)?;
                    terminal
                        .backend_mut()
                        .scroll_region_up(0..screen_height, chunk)
                        .map_err(io_error)?;
                    left -= chunk;
                }
                terminal.clear().map_err(io_error)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{TerminalOptions, Viewport};

    #[test]
    fn initial_viewport_area_starts_at_cursor_when_it_fits() {
        assert_eq!(
            initial_viewport_area((80, 24), 8, 10),
            Rect::new(0, 10, 80, 8)
        );
    }

    #[test]
    fn initial_viewport_area_bottom_aligns_when_cursor_would_overflow() {
        assert_eq!(
            initial_viewport_area((80, 24), 8, 20),
            Rect::new(0, 16, 80, 8)
        );
    }

    #[test]
    fn viewport_area_grows_without_reanchoring_from_cursor() {
        let previous = Rect::new(0, 10, 80, 3);

        let next = next_viewport_area(previous, (80, 24), 8);

        assert_eq!(next, Rect::new(0, 10, 80, 8));
    }

    #[test]
    fn viewport_area_bottom_aligns_when_growth_would_overflow() {
        let previous = Rect::new(0, 18, 80, 4);

        let next = next_viewport_area(previous, (80, 24), 8);

        assert_eq!(next, Rect::new(0, 16, 80, 8));
    }

    #[test]
    fn viewport_growth_scrolls_displaced_rows_into_scrollback() {
        let previous = Rect::new(0, 18, 80, 4);
        let next = next_viewport_area(previous, (80, 24), 8);

        assert_eq!(scroll_rows_for_viewport_growth(previous, next), 2);
    }

    #[test]
    fn viewport_growth_uses_free_rows_without_scrolling_history() {
        let previous = Rect::new(0, 10, 80, 4);
        let next = next_viewport_area(previous, (80, 24), 8);

        assert_eq!(scroll_rows_for_viewport_growth(previous, next), 0);
    }

    #[test]
    fn stale_rows_after_shrink_are_below_new_viewport() {
        let previous = Rect::new(0, 10, 80, 8);
        let next = Rect::new(0, 10, 80, 3);

        assert_eq!(
            stale_rows_after_shrink(previous, next),
            Some(Rect::new(0, 13, 80, 5))
        );
    }

    #[test]
    fn stale_rows_after_shrink_clears_across_width_changes() {
        let previous = Rect::new(0, 10, 80, 8);
        let next = Rect::new(0, 10, 100, 3);

        assert_eq!(
            stale_rows_after_shrink(previous, next),
            Some(Rect::new(0, 13, 100, 5))
        );
    }

    #[test]
    fn history_insert_plan_pushes_viewport_down_before_bottom_alignment() {
        let steps = plan_history_insert(Rect::new(0, 10, 80, 4), 20, 3);

        assert_eq!(
            steps,
            vec![HistoryInsertStep::PushViewportDown {
                draw_y: 10,
                draw_height: 3,
                next_viewport: Rect::new(0, 13, 80, 4),
            }]
        );
    }

    #[test]
    fn history_insert_plan_scrolls_above_bottom_aligned_viewport() {
        let steps = plan_history_insert(Rect::new(0, 16, 80, 4), 20, 2);

        assert_eq!(
            steps,
            vec![HistoryInsertStep::ScrollAbove {
                draw_y: 14,
                draw_height: 2,
            }]
        );
    }

    #[test]
    fn history_insert_plan_handles_full_height_viewport() {
        let steps = plan_history_insert(Rect::new(0, 0, 80, 20), 20, 2);

        assert_eq!(
            steps,
            vec![HistoryInsertStep::FullHeight { draw_height: 2 }]
        );
    }

    /// A full-height Viewport on a `TestBackend` that has drawn its live rows.
    fn full_height_terminal(rows: u16) -> (Terminal<ratatui::backend::TestBackend>, Rect) {
        let area = Rect::new(0, 0, 20, rows);
        let mut terminal = Terminal::with_options(
            ratatui::backend::TestBackend::new(20, rows),
            TerminalOptions {
                viewport: Viewport::Fixed(area),
            },
        )
        .unwrap();
        draw_live(&mut terminal, rows);
        (terminal, area)
    }

    fn draw_live(terminal: &mut Terminal<ratatui::backend::TestBackend>, rows: u16) {
        terminal
            .draw(|frame| {
                let live: Vec<Line> = (0..rows).map(|n| Line::from(format!("live {n}"))).collect();
                frame.render_widget(Paragraph::new(Text::from(live)), frame.area());
            })
            .unwrap();
    }

    fn history(count: usize) -> Vec<Line<'static>> {
        (0..count).map(|n| Line::from(format!("h{n}"))).collect()
    }

    fn assert_full_height_insert(rows: u16, count: usize) {
        let (mut terminal, mut area) = full_height_terminal(rows);

        insert_history_lines(&mut terminal, &mut area, rows, history(count)).unwrap();

        let expected: Vec<String> = (0..count)
            .map(|n| format!("{:<20}", format!("h{n}")))
            .collect();
        terminal
            .backend()
            .assert_scrollback_lines(expected.iter().map(String::as_str));
        // The same frame repaints the whole Viewport, which the insert scrolled away.
        draw_live(&mut terminal, rows);
        let live: Vec<String> = (0..rows)
            .map(|n| format!("{:<20}", format!("live {n}")))
            .collect();
        terminal
            .backend()
            .assert_buffer_lines(live.iter().map(String::as_str));
    }

    #[test]
    fn a_full_height_viewport_sends_fewer_lines_than_the_screen_to_scrollback() {
        assert_full_height_insert(6, 3);
    }

    #[test]
    fn a_screen_without_rows_fails_the_insert_instead_of_looping() {
        let (mut terminal, mut area) = full_height_terminal(6);

        let result = insert_history_lines(&mut terminal, &mut area, 0, history(3));

        assert!(result.is_err());
    }

    #[test]
    fn a_full_height_viewport_sends_more_lines_than_the_screen_to_scrollback_in_order() {
        assert_full_height_insert(6, 14);
        assert_full_height_insert(6, 6);
    }
}
