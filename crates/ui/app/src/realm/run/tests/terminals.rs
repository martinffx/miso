use super::*;
use crate::realm::herdr_status::ProgramStatus;

pub(super) struct FakeTerminal {
    pub(super) draws: usize,
    pub(super) fail_draw: bool,
    pub(super) fail_restore: bool,
    pub(super) restored: bool,
    /// How often the terminal was given away and taken back.
    pub(super) suspends: usize,
    pub(super) resumes: usize,
    pub(super) fail_resume: bool,
    pub(super) statuses: Vec<ProgramStatus>,
    pub(super) clipboard: Vec<String>,
    pub(super) width: u16,
    pub(super) last_height: u16,
    pub(super) screen_height: Option<u16>,
    pub(super) buffer: Option<ratatui::buffer::Buffer>,
    /// Whether a draw has changed `buffer` since the Runtime last asked.
    pub(super) screen_changed: bool,
    /// How long each draw takes, on the clock the Runtime reads: a slow terminal or a large frame.
    pub(super) draw_cost: Option<(FakeClock, Duration)>,
}

impl Default for FakeTerminal {
    fn default() -> Self {
        Self {
            draws: 0,
            fail_draw: false,
            fail_restore: false,
            restored: false,
            suspends: 0,
            resumes: 0,
            fail_resume: false,
            statuses: Vec::new(),
            clipboard: Vec::new(),
            width: 80,
            last_height: 0,
            screen_height: None,
            buffer: None,
            screen_changed: false,
            draw_cost: None,
        }
    }
}

impl MisoTerminal for FakeTerminal {
    fn draw<F>(&mut self, _render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        if self.fail_draw {
            return Err(io::Error::other("draw failed"));
        }
        Ok(())
    }

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.last_height = height;
        self.draws += 1;
        if let Some((clock, cost)) = &self.draw_cost {
            clock.advance(*cost);
        }
        if self.screen_height.is_some() && !self.fail_draw {
            let backend = ratatui::backend::TestBackend::new(self.width, height);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal.draw(render).unwrap();
            let buffer = Some(terminal.backend().buffer().clone());
            self.screen_changed |= buffer != self.buffer;
            self.buffer = buffer;
            Ok(())
        } else {
            self.draw(render)
        }
    }

    fn take_screen_changed(&mut self) -> bool {
        std::mem::take(&mut self.screen_changed)
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        Ok((self.width, self.screen_height.unwrap_or(self.last_height)))
    }

    fn report_status(&mut self, status: ProgramStatus) -> io::Result<()> {
        self.statuses.push(status);
        Ok(())
    }

    fn write_clipboard(&mut self, sequence: &str) -> io::Result<()> {
        self.clipboard.push(sequence.into());
        Ok(())
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.suspends += 1;
        Ok(())
    }

    fn resume(&mut self) -> io::Result<()> {
        self.resumes += 1;
        if self.fail_resume {
            return Err(io::Error::other("resume failed"));
        }
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        self.restored = true;
        if self.fail_restore {
            return Err(io::Error::other("restore failed"));
        }
        Ok(())
    }
}

/// A terminal backed by `ratatui::TestBackend` so that the render closure
/// is actually invoked in tests.
pub(super) struct TestBackendTerminal {
    pub(super) terminal: ratatui::Terminal<ratatui::backend::TestBackend>,
    pub(super) last_height: u16,
}

impl TestBackendTerminal {
    pub(super) fn new(width: u16, height: u16) -> Self {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
        Self {
            terminal,
            last_height: height,
        }
    }
}

impl MisoTerminal for TestBackendTerminal {
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.terminal
            .draw(render)
            .map(|_frame| ())
            .or_else(|e| match e {})
    }

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.last_height = height;
        self.draw(render)
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        let size = self.terminal.size().expect("TestBackend never fails");
        Ok((size.width, size.height))
    }

    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
}
