use std::io;

use ratatui::crossterm::cursor::MoveTo;
use ratatui::crossterm::style::Print;
use ratatui::text::{Line, Text};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::{CompletedFrame, Frame, TerminalOptions, Viewport};
use tuirealm::terminal::{CrosstermTerminalAdapter, TerminalAdapter, TerminalError};

const INLINE_VIEWPORT_HEIGHT: u16 = 8;

pub trait MisoTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<CompletedFrame<'_>>
    where
        F: FnOnce(&mut Frame<'_>);

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}

#[derive(Debug)]
pub struct RealmTerminal {
    adapter: CrosstermTerminalAdapter,
    restored: bool,
}

impl RealmTerminal {
    pub fn new() -> io::Result<Self> {
        let mut adapter = CrosstermTerminalAdapter::new_with_options(Self::terminal_options())
            .map_err(to_io_error)?;
        adapter.enable_raw_mode().map_err(to_io_error)?;
        Ok(Self {
            adapter,
            restored: false,
        })
    }

    pub fn terminal_options() -> TerminalOptions {
        TerminalOptions {
            viewport: Viewport::Inline(INLINE_VIEWPORT_HEIGHT),
        }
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
    fn draw<F>(&mut self, render: F) -> io::Result<CompletedFrame<'_>>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.adapter.draw(render).map_err(to_io_error)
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
        let cursor_result = self.adapter.raw_mut().show_cursor();
        let restore_result = self.adapter.restore();
        self.restored = true;
        viewport_result.and(cursor_result).and(restore_result)
    }
}

impl Drop for RealmTerminal {
    fn drop(&mut self) {
        let _ = self.restore();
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
        assert_eq!(
            RealmTerminal::terminal_options().viewport,
            Viewport::Inline(INLINE_VIEWPORT_HEIGHT)
        );
    }
}
