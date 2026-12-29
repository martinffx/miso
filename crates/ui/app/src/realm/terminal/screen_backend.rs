//! A crossterm backend that asks its owner for the screen's size and cursor instead of the
//! process's tty, so the terminal can be driven over any `Write` (a test's virtual screen) and not only stdout.

use std::io::{self, Write};

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::{cursor, terminal};
use ratatui::layout::{Position, Size};

/// What the backend reads back from the screen it draws on.
#[derive(Debug, Clone, Copy)]
pub(in crate::realm) struct Screen {
    /// Width and height in cells.
    pub size: fn() -> io::Result<(u16, u16)>,
    /// Column and row of the cursor.
    pub cursor: fn() -> io::Result<(u16, u16)>,
}

impl Screen {
    /// The process's own terminal.
    pub(super) const REAL: Screen = Screen {
        size: terminal::size,
        cursor: cursor::position,
    };
}

/// What the terminal's cursor is known to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorState {
    /// Something reached the terminal that could have moved or shown it.
    Unknown,
    Hidden,
    /// Shown, and where, once a frame has placed it.
    Shown(Option<Position>),
}

#[derive(Debug)]
pub(super) struct ScreenBackend<W: Write> {
    inner: CrosstermBackend<W>,
    screen: Screen,
    cursor: CursorState,
    /// Something was written since the last flush.
    unflushed: bool,
    /// Something was written since `take_changed`.
    changed: bool,
}

impl<W: Write> ScreenBackend<W> {
    pub(super) fn new(writer: W, screen: Screen) -> Self {
        Self {
            inner: CrosstermBackend::new(writer),
            screen,
            cursor: CursorState::Unknown,
            unflushed: false,
            changed: false,
        }
    }

    /// For every operation but an unchanged frame's: it writes, and may move or show the cursor.
    fn touch(&mut self) -> &mut CrosstermBackend<W> {
        self.cursor = CursorState::Unknown;
        self.unflushed = true;
        self.changed = true;
        &mut self.inner
    }

    pub(super) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn flush_written(&mut self) -> io::Result<()> {
        if self.unflushed {
            Backend::flush(&mut self.inner)?;
            self.unflushed = false;
        }
        Ok(())
    }
}

impl<W: Write> Write for ScreenBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.touch().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_written()
    }
}

/// An unchanged frame is an empty diff, the cursor hidden or shown where it was, and a flush, and
/// writes nothing: ratatui asks for all three on every frame.
impl<W: Write> Backend for ScreenBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut content = content.peekable();
        if content.peek().is_none() {
            return Ok(());
        }
        // A shown cursor would run along the cells as they are written. The frame shows or hides
        // it again after them.
        self.hide_cursor()?;
        self.touch().draw(content)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.touch().append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        if self.cursor == CursorState::Hidden {
            return Ok(());
        }
        self.touch().hide_cursor()?;
        self.cursor = CursorState::Hidden;
        Ok(())
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        if matches!(self.cursor, CursorState::Shown(_)) {
            return Ok(());
        }
        self.touch().show_cursor()?;
        self.cursor = CursorState::Shown(None);
        Ok(())
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        let (x, y) = (self.screen.cursor)()?;
        Ok(Position { x, y })
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let position = position.into();
        if self.cursor == CursorState::Shown(Some(position)) {
            return Ok(());
        }
        let shown = matches!(self.cursor, CursorState::Shown(_));
        self.touch().set_cursor_position(position)?;
        if shown {
            self.cursor = CursorState::Shown(Some(position));
        }
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        self.touch().clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.touch().clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        let (width, height) = (self.screen.size)()?;
        Ok(Size { width, height })
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        // It only reads.
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_written()
    }

    fn scroll_region_up(&mut self, region: std::ops::Range<u16>, amount: u16) -> io::Result<()> {
        self.touch().scroll_region_up(region, amount)
    }

    fn scroll_region_down(&mut self, region: std::ops::Range<u16>, amount: u16) -> io::Result<()> {
        self.touch().scroll_region_down(region, amount)
    }
}

#[cfg(test)]
mod tests;
