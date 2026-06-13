use std::io;

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{self, supports_keyboard_enhancement};
use ratatui::layout::Rect;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

const MIN_INLINE_VIEWPORT_HEIGHT: u16 = 8;

pub trait MisoTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn size(&self) -> io::Result<(u16, u16)>;

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}

#[derive(Debug)]
pub struct RealmTerminal {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    kbd_enhanced: bool,
    restored: bool,
    last_height: u16,
    last_area: Rect,
}

impl RealmTerminal {
    pub fn new() -> io::Result<Self> {
        #[cfg(not(test))]
        Self::print_start_separator()?;
        let mut terminal = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Inline(MIN_INLINE_VIEWPORT_HEIGHT),
            },
        )?;
        let last_area = terminal.get_frame().area();
        terminal::enable_raw_mode()?;
        let kbd_enhanced = Self::keyboard_enhancement_supported();
        if kbd_enhanced {
            let _ = ratatui::crossterm::execute!(
                terminal.backend_mut(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        Ok(Self {
            terminal,
            kbd_enhanced,
            restored: false,
            last_height: MIN_INLINE_VIEWPORT_HEIGHT,
            last_area,
        })
    }

    #[cfg(not(test))]
    fn print_start_separator() -> io::Result<()> {
        let (width, _) = terminal::size().unwrap_or((80, 24));
        let line = "─".repeat(width as usize);
        ratatui::crossterm::execute!(io::stdout(), Print(line), Print("\n"))
    }

    fn keyboard_enhancement_supported() -> bool {
        supports_keyboard_enhancement().unwrap_or(false)
    }

    #[cfg(test)]
    pub fn last_height(&self) -> u16 {
        self.last_height
    }

    fn finish_inline_viewport(&mut self) -> io::Result<()> {
        let viewport_bottom = self.terminal.get_frame().area().bottom();
        ratatui::crossterm::execute!(
            self.terminal.backend_mut(),
            MoveTo(0, viewport_bottom),
            Print("\n"),
        )
    }

    fn pop_keyboard_enhancement_flags(&mut self) -> io::Result<()> {
        if !self.kbd_enhanced {
            return Ok(());
        }
        ratatui::crossterm::execute!(self.terminal.backend_mut(), PopKeyboardEnhancementFlags)
    }
}

impl MisoTerminal for RealmTerminal {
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
        if self.last_height != height {
            let _ = self.terminal.draw(|_| {});
            ratatui::crossterm::execute!(self.terminal.backend_mut(), MoveTo(0, self.last_area.y))?;
            self.terminal = Terminal::with_options(
                CrosstermBackend::new(io::stdout()),
                TerminalOptions {
                    viewport: Viewport::Inline(height),
                },
            )?;
            self.last_height = height;
        }
        let frame = self.terminal.draw(render)?;
        self.last_area = frame.area;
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
        if lines.is_empty() {
            return Ok(());
        }
        let height = u16::try_from(lines.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "history insert exceeds terminal height type",
            )
        })?;
        self.terminal.insert_before(height, |buffer| {
            let text = Text::from(lines);
            let paragraph = Paragraph::new(text);
            paragraph.render(buffer.area, buffer);
        })
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        let viewport_result = self.finish_inline_viewport();
        let keyboard_result = self.pop_keyboard_enhancement_flags();
        let cursor_result = self.terminal.show_cursor();
        let raw_mode_result = terminal::disable_raw_mode();
        self.restored = true;
        viewport_result
            .and(keyboard_result)
            .and(cursor_result)
            .and(raw_mode_result)
    }
}

impl Drop for RealmTerminal {
    fn drop(&mut self) {
        if let Err(err) = self.restore() {
            tracing::warn!(error = %err, "failed to restore realm terminal during drop");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_initializes_with_compact_height() {
        let Ok(terminal) = RealmTerminal::new() else {
            return;
        };
        assert_eq!(terminal.last_height(), MIN_INLINE_VIEWPORT_HEIGHT);
    }

    #[test]
    fn terminal_height_is_at_least_minimum() {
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
        let Ok(mut terminal) = RealmTerminal::new() else {
            return;
        };
        assert_eq!(terminal.last_height(), MIN_INLINE_VIEWPORT_HEIGHT);

        terminal.draw_with_height(12, |_frame| {}).unwrap();

        assert_eq!(terminal.last_height(), 12);
    }
}
