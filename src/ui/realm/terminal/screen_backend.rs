//! A crossterm backend that asks its owner for the screen's size and cursor instead of the
//! process's tty, so the terminal can be driven over any `Write` (a test's virtual screen) and not only stdout.

use std::io::{self, Write};

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::{cursor, terminal};
use ratatui::layout::{Position, Size};

/// What the backend reads back from the screen it draws on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Screen {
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

#[derive(Debug)]
pub(super) struct ScreenBackend<W: Write> {
    inner: CrosstermBackend<W>,
    screen: Screen,
}

impl<W: Write> ScreenBackend<W> {
    pub(super) fn new(writer: W, screen: Screen) -> Self {
        Self {
            inner: CrosstermBackend::new(writer),
            screen,
        }
    }
}

impl<W: Write> Write for ScreenBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

impl<W: Write> Backend for ScreenBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        let (x, y) = (self.screen.cursor)()?;
        Ok(Position { x, y })
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        let (width, height) = (self.screen.size)()?;
        Ok(Size { width, height })
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }

    fn scroll_region_up(&mut self, region: std::ops::Range<u16>, amount: u16) -> io::Result<()> {
        self.inner.scroll_region_up(region, amount)
    }

    fn scroll_region_down(&mut self, region: std::ops::Range<u16>, amount: u16) -> io::Result<()> {
        self.inner.scroll_region_down(region, amount)
    }
}
