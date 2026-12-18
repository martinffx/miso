use std::io::{self, Write};

mod screen_backend;

use screen_backend::{Screen, ScreenBackend};

use super::herdr_status::{self, ProgramStatus};

use ratatui::backend::Backend;
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::cursor::{MoveTo, position as cursor_position};
use ratatui::crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{self, Clear, ClearType, supports_keyboard_enhancement};
use ratatui::layout::Rect;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

const MIN_INLINE_VIEWPORT_HEIGHT: u16 = 8;

fn initial_viewport_area(screen_size: (u16, u16), desired_height: u16, cursor_y: u16) -> Rect {
    let height = desired_height.min(screen_size.1).max(1);
    let y = if cursor_y.saturating_add(height) > screen_size.1 {
        screen_size.1.saturating_sub(height)
    } else {
        cursor_y
    };

    Rect::new(0, y, screen_size.0, height)
}

fn next_viewport_area(previous: Rect, screen_size: (u16, u16), desired_height: u16) -> Rect {
    let height = desired_height.min(screen_size.1).max(1);
    let width = screen_size.0;
    let lowest_y = screen_size.1.saturating_sub(height);
    // Once the live area touches the bottom of the screen it stays there, whatever its height.
    let y = if previous.bottom() >= screen_size.1 {
        lowest_y
    } else {
        previous.y.min(lowest_y)
    };

    Rect::new(0, y, width, height)
}

fn stale_rows_after_shrink(previous: Rect, next: Rect) -> Option<Rect> {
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

/// The rows a shrink that kept the bottom row frees above the new viewport.
fn stale_rows_above_after_shrink(previous: Rect, next: Rect) -> Option<Rect> {
    if next.y <= previous.y {
        return None;
    }

    Some(Rect::new(
        previous.x.min(next.x),
        previous.y,
        previous.width.max(next.width),
        next.y - previous.y,
    ))
}

fn scroll_rows_for_viewport_growth(previous: Rect, next: Rect) -> u16 {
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
fn insert_history_lines<B: Backend>(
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
                terminal
                    .backend_mut()
                    .scroll_region_up(0..viewport_area.y, draw_height)
                    .map_err(io_error)?;
                remaining = draw_history_lines(terminal, width, draw_y, draw_height, remaining)?;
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

pub trait MisoTerminal {
    #[cfg(test)]
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn size(&self) -> io::Result<(u16, u16)>;

    fn set_inspection(&mut self, _active: bool) -> io::Result<()> {
        Ok(())
    }

    /// Reports the Program Status to the hosting terminal; a terminal with no host to tell does nothing.
    fn report_status(&mut self, _status: ProgramStatus) -> io::Result<()> {
        Ok(())
    }

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}

/// The real terminal by default; any other `Write` backend lets a test replay the output on a
/// virtual screen.
#[derive(Debug)]
pub struct RealmTerminal<W: Write = io::Stdout> {
    terminal: Terminal<ScreenBackend<W>>,
    /// Opens a fresh writer to the same screen, for a Terminal rebuilt after inspection.
    open: fn() -> W,
    screen: Screen,
    kbd_enhanced: bool,
    /// Whether the pane is a herdr pane, which takes the Program Status.
    reports_status: bool,
    restored: bool,
    last_height: u16,
    viewport_area: Rect,
    root_viewport: Option<Rect>,
}

impl RealmTerminal {
    pub fn new() -> io::Result<Self> {
        let screen_size = terminal::size().unwrap_or((80, 24));
        let cursor_y = cursor_position()
            .map(|(_, y)| y)
            .unwrap_or_else(|_| screen_size.1.saturating_sub(MIN_INLINE_VIEWPORT_HEIGHT));
        let viewport_area =
            initial_viewport_area(screen_size, MIN_INLINE_VIEWPORT_HEIGHT, cursor_y);
        #[cfg(not(test))]
        Self::reserve_viewport_rows(viewport_area.height)?;
        let mut terminal = Terminal::with_options(
            ScreenBackend::new(io::stdout(), Screen::REAL),
            TerminalOptions {
                viewport: Viewport::Fixed(viewport_area),
            },
        )?;
        terminal::enable_raw_mode()?;
        // A paste arrives as one `Event::Paste`, not as keys (its line breaks would be Enter).
        ratatui::crossterm::execute!(terminal.backend_mut(), EnableBracketedPaste)?;
        let kbd_enhanced = Self::keyboard_enhancement_supported();
        if kbd_enhanced {
            let _ = ratatui::crossterm::execute!(
                terminal.backend_mut(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        Ok(Self {
            terminal,
            open: io::stdout,
            screen: Screen::REAL,
            kbd_enhanced,
            reports_status: herdr_status::in_herdr(),
            restored: false,
            last_height: MIN_INLINE_VIEWPORT_HEIGHT,
            viewport_area,
            root_viewport: None,
        })
    }

    fn keyboard_enhancement_supported() -> bool {
        supports_keyboard_enhancement().unwrap_or(false)
    }

    #[cfg(not(test))]
    fn reserve_viewport_rows(height: u16) -> io::Result<()> {
        for _ in 0..height {
            ratatui::crossterm::execute!(io::stdout(), Print("\n"))?;
        }
        Ok(())
    }
}

impl<W: Write> RealmTerminal<W> {
    #[cfg(test)]
    pub fn last_height(&self) -> u16 {
        self.last_height
    }

    /// A terminal over `open`'s writer with its viewport already at `viewport_area`, touching
    /// neither the real terminal's modes nor its cursor.
    #[cfg(test)]
    fn over(open: fn() -> W, screen: Screen, viewport_area: Rect) -> io::Result<Self> {
        Ok(Self {
            terminal: Terminal::with_options(
                ScreenBackend::new(open(), screen),
                TerminalOptions {
                    viewport: Viewport::Fixed(viewport_area),
                },
            )?,
            open,
            screen,
            kbd_enhanced: false,
            reports_status: false,
            // There are no modes of the real terminal to give back.
            restored: true,
            last_height: viewport_area.height,
            viewport_area,
            root_viewport: None,
        })
    }

    fn finish_viewport(&mut self) -> io::Result<()> {
        ratatui::crossterm::execute!(
            self.terminal.backend_mut(),
            MoveTo(0, self.viewport_area.bottom().saturating_sub(1)),
            Print("\n")
        )
    }

    fn clear_rect(&mut self, area: Rect) -> io::Result<()> {
        for y in area.y..area.bottom() {
            ratatui::crossterm::execute!(
                self.terminal.backend_mut(),
                MoveTo(area.x, y),
                Clear(ClearType::CurrentLine)
            )?;
        }
        Ok(())
    }

    fn preserve_rows_before_viewport_growth(
        &mut self,
        rows: u16,
        screen_height: u16,
    ) -> io::Result<()> {
        if rows == 0 {
            return Ok(());
        }

        let bottom = screen_height.saturating_sub(1);
        for _ in 0..rows {
            ratatui::crossterm::execute!(
                self.terminal.backend_mut(),
                MoveTo(0, bottom),
                Print("\n")
            )?;
        }
        Ok(())
    }
}

impl<W: Write> MisoTerminal for RealmTerminal<W> {
    #[cfg(test)]
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.draw_with_height(self.last_height, render)
    }

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        let screen_size =
            (self.screen.size)().unwrap_or((self.viewport_area.width, self.viewport_area.bottom()));
        if self.root_viewport.is_some() {
            let area = Rect::new(0, 0, screen_size.0, screen_size.1);
            if area != self.viewport_area {
                self.viewport_area = area;
                self.terminal.resize(area)?;
                self.terminal.clear()?;
            }
            self.terminal.draw(render)?;
            return Ok(());
        }
        let next_area = next_viewport_area(self.viewport_area, screen_size, height);
        if self.viewport_area != next_area {
            let previous_area = self.viewport_area;
            self.preserve_rows_before_viewport_growth(
                scroll_rows_for_viewport_growth(previous_area, next_area),
                screen_size.1,
            )?;
            for stale_area in [
                stale_rows_after_shrink(previous_area, next_area),
                stale_rows_above_after_shrink(previous_area, next_area),
            ]
            .into_iter()
            .flatten()
            {
                self.clear_rect(stale_area)?;
            }
            self.viewport_area = next_area;
            self.terminal
                .resize(self.viewport_area)
                .map_err(|err| io::Error::other(err.to_string()))?;
            self.terminal.clear()?;
        }
        self.last_height = height;
        self.terminal.draw(render)?;
        Ok(())
    }

    fn set_inspection(&mut self, active: bool) -> io::Result<()> {
        if active == self.root_viewport.is_some() {
            return Ok(());
        }
        if active {
            ratatui::crossterm::execute!(
                self.terminal.backend_mut(),
                terminal::EnterAlternateScreen
            )?;
            self.root_viewport = Some(self.viewport_area);
            let (width, height) = (self.screen.size)()?;
            self.viewport_area = Rect::new(0, 0, width, height);
        } else if let Some(root) = self.root_viewport {
            ratatui::crossterm::execute!(
                self.terminal.backend_mut(),
                terminal::LeaveAlternateScreen
            )?;
            self.root_viewport = None;
            let screen_size = (self.screen.size)()?;
            self.viewport_area = next_viewport_area(root, screen_size, root.height);
            self.preserve_rows_before_viewport_growth(
                scroll_rows_for_viewport_growth(root, self.viewport_area),
                screen_size.1,
            )?;
            // Ratatui resize clears the entire screen on horizontal shrink.
            // A fresh fixed viewport preserves native root history on return.
            self.terminal = Terminal::with_options(
                ScreenBackend::new((self.open)(), self.screen),
                TerminalOptions {
                    viewport: Viewport::Fixed(self.viewport_area),
                },
            )?;
            self.terminal.clear()?;
            return Ok(());
        }
        self.terminal.resize(self.viewport_area)?;
        self.terminal.clear()?;
        Ok(())
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        let size = self
            .terminal
            .size()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok((size.width, size.height))
    }

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
        if self.root_viewport.is_some() {
            return Err(io::Error::other(
                "cannot insert root history during inspection",
            ));
        }
        if lines.is_empty() {
            return Ok(());
        }
        let screen_height = (self.screen.size)()
            .map(|(_, height)| height)
            .unwrap_or_else(|_| self.viewport_area.bottom());
        insert_history_lines(
            &mut self.terminal,
            &mut self.viewport_area,
            screen_height,
            lines,
        )
    }

    fn report_status(&mut self, status: ProgramStatus) -> io::Result<()> {
        if !self.reports_status {
            return Ok(());
        }
        let backend = self.terminal.backend_mut();
        Write::write_all(backend, herdr_status::sequence(status).as_bytes())?;
        Backend::flush(backend)
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        let inspection_result = self.set_inspection(false);
        let viewport_result = self.finish_viewport();
        // `set_inspection(false)` already left the alternate screen.
        let modes_result = restore_terminal_modes(false, self.kbd_enhanced);
        self.restored = true;
        inspection_result.and(viewport_result).and(modes_result)
    }
}

/// Gives the shell its terminal modes back, whatever state the UI was in: optionally leaves the
/// alternate screen and pops the keyboard-enhancement flags, then turns off bracketed paste,
/// shows the cursor and disables
/// raw mode. Every step is attempted; the first error is returned. It touches no `RealmTerminal`
/// state, so a signal handler can call it too.
pub fn restore_terminal_modes(
    leave_alternate_screen: bool,
    pop_keyboard_flags: bool,
) -> io::Result<()> {
    let mut out = io::stdout();
    let alternate = if leave_alternate_screen {
        ratatui::crossterm::execute!(out, terminal::LeaveAlternateScreen)
    } else {
        Ok(())
    };
    let keyboard = if pop_keyboard_flags {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    } else {
        Ok(())
    };
    let paste = ratatui::crossterm::execute!(out, DisableBracketedPaste);
    let cursor = ratatui::crossterm::execute!(out, ratatui::crossterm::cursor::Show);
    let raw_mode = terminal::disable_raw_mode();
    alternate.and(keyboard).and(paste).and(cursor).and(raw_mode)
}

impl<W: Write> Drop for RealmTerminal<W> {
    fn drop(&mut self) {
        if let Err(err) = self.restore() {
            tracing::warn!(error = %err, "failed to restore realm terminal during drop");
        }
    }
}

#[cfg(test)]
mod inspection_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn has_interactive_terminal() -> bool {
        use std::io::IsTerminal;

        io::stdin().is_terminal() && io::stdout().is_terminal()
    }

    #[test]
    fn terminal_initializes_with_compact_height() {
        if !has_interactive_terminal() {
            return;
        }

        let Ok(terminal) = RealmTerminal::new() else {
            return;
        };
        assert_eq!(terminal.last_height(), MIN_INLINE_VIEWPORT_HEIGHT);
    }

    #[test]
    fn terminal_height_is_at_least_minimum() {
        if !has_interactive_terminal() {
            return;
        }

        let Ok(terminal) = RealmTerminal::new() else {
            return;
        };
        assert!(terminal.last_height() >= MIN_INLINE_VIEWPORT_HEIGHT);
    }

    #[test]
    fn keyboard_enhancement_probe_does_not_error() {
        let _ = RealmTerminal::keyboard_enhancement_supported();
    }

    #[test]
    fn draw_with_height_changes_last_height() {
        if !has_interactive_terminal() {
            return;
        }

        let Ok(mut terminal) = RealmTerminal::new() else {
            return;
        };
        assert_eq!(terminal.last_height(), MIN_INLINE_VIEWPORT_HEIGHT);

        if terminal.draw_with_height(12, |_frame| {}).is_err() {
            return;
        }

        assert_eq!(terminal.last_height(), 12);
    }

    #[test]
    fn insert_history_accepts_non_empty_lines() {
        if !has_interactive_terminal() {
            return;
        }

        let Ok(mut terminal) = RealmTerminal::new() else {
            return;
        };

        let result = terminal.insert_history(vec![Line::from("history")]);

        assert!(result.is_ok());
    }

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
