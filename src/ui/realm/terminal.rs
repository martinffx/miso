use std::io;

use crate::ui::realm::text::sanitize_terminal_text;
use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{self, supports_keyboard_enhancement};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::{Frame, TerminalOptions, Viewport};
use tuirealm::terminal::{CrosstermTerminalAdapter, TerminalAdapter, TerminalError};

const MIN_INLINE_VIEWPORT_HEIGHT: u16 = 8;

pub trait MisoTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}

#[derive(Debug)]
pub struct RealmTerminal {
    adapter: CrosstermTerminalAdapter,
    kbd_enhanced: bool,
    restored: bool,
}

impl RealmTerminal {
    pub fn new() -> io::Result<Self> {
        let mut adapter = CrosstermTerminalAdapter::new_with_options(Self::terminal_options())
            .map_err(to_io_error)?;
        adapter.enable_raw_mode().map_err(to_io_error)?;
        let kbd_enhanced = Self::keyboard_enhancement_supported();
        if kbd_enhanced {
            let _ = ratatui::crossterm::execute!(
                adapter.raw_mut().backend_mut(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        Ok(Self {
            adapter,
            kbd_enhanced,
            restored: false,
        })
    }

    pub fn terminal_options() -> TerminalOptions {
        TerminalOptions {
            viewport: Viewport::Inline(Self::inline_viewport_height()),
        }
    }

    fn inline_viewport_height() -> u16 {
        terminal::size()
            .map(|(_, height)| Self::inline_viewport_height_for_terminal(height))
            .unwrap_or(MIN_INLINE_VIEWPORT_HEIGHT)
    }

    fn inline_viewport_height_for_terminal(terminal_height: u16) -> u16 {
        terminal_height.max(MIN_INLINE_VIEWPORT_HEIGHT)
    }

    fn keyboard_enhancement_supported() -> bool {
        supports_keyboard_enhancement().unwrap_or(false)
    }

    fn finish_inline_viewport(&mut self) -> io::Result<()> {
        let viewport_bottom = self.adapter.raw_mut().get_frame().area().bottom();
        ratatui::crossterm::execute!(
            self.adapter.raw_mut().backend_mut(),
            MoveTo(0, viewport_bottom),
            Print("\n"),
        )
    }
}

impl MisoTerminal for RealmTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.adapter.draw(render).map_err(to_io_error)?;
        Ok(())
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

        self.adapter.raw_mut().insert_before(height, |buffer| {
            let lines = lines
                .into_iter()
                .map(|line| Line::from(sanitize_terminal_text(&line.to_string())))
                .collect::<Vec<_>>();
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
        let cursor_result = self.adapter.raw_mut().show_cursor();
        let restore_result = self.adapter.restore();
        self.restored = true;
        viewport_result
            .and(keyboard_result)
            .and(cursor_result)
            .and(restore_result)
    }
}

impl RealmTerminal {
    fn pop_keyboard_enhancement_flags(&mut self) -> io::Result<()> {
        if !self.kbd_enhanced {
            return Ok(());
        }

        ratatui::crossterm::execute!(
            self.adapter.raw_mut().backend_mut(),
            PopKeyboardEnhancementFlags
        )
    }
}

impl Drop for RealmTerminal {
    fn drop(&mut self) {
        if let Err(err) = self.restore() {
            tracing::warn!(error = %err, "failed to restore realm terminal during drop");
        }
    }
}

fn to_io_error(error: TerminalError) -> io::Error {
    io::Error::other(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_options_use_inline_viewport() {
        let Viewport::Inline(height) = RealmTerminal::terminal_options().viewport else {
            panic!("terminal options should use inline viewport");
        };

        assert!(height >= MIN_INLINE_VIEWPORT_HEIGHT);
    }

    #[test]
    fn inline_viewport_uses_terminal_height() {
        assert_eq!(RealmTerminal::inline_viewport_height_for_terminal(24), 24);
    }

    #[test]
    fn inline_viewport_has_minimum_height() {
        assert_eq!(RealmTerminal::inline_viewport_height_for_terminal(4), 8);
    }

    #[test]
    fn keyboard_enhancement_probe_does_not_error() {
        let _ = RealmTerminal::keyboard_enhancement_supported();
    }
}
