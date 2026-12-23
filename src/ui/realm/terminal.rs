use std::io::{self, Write};

mod inline;
mod screen_backend;

use inline::{
    initial_viewport_area, insert_history_lines, next_viewport_area,
    scroll_rows_for_viewport_growth, stale_rows_after_shrink,
};
use screen_backend::{Screen, ScreenBackend};

use super::herdr_status::{self, ProgramStatus};

use ratatui::backend::Backend;
use ratatui::crossterm::cursor::{MoveTo, position as cursor_position};
use ratatui::crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{self, Clear, ClearType, supports_keyboard_enhancement};
use ratatui::layout::Rect;
use ratatui::text::Line;
#[cfg(test)]
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

const MIN_INLINE_VIEWPORT_HEIGHT: u16 = 8;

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
            if let Some(stale_area) = stale_rows_after_shrink(previous_area, next_area) {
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
}
