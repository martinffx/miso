use std::cell::Cell;
use std::io::{self, Write};

mod screen_backend;

pub(super) use screen_backend::Screen;
use screen_backend::ScreenBackend;

use super::herdr_status::{self, ProgramStatus};

use ratatui::backend::Backend;
use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen,
    supports_keyboard_enhancement,
};
use ratatui::layout::Rect;
#[cfg(test)]
use ratatui::text::Line;
#[cfg(test)]
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

/// Buttons and the wheel (1000) and drags (1002), reported in SGR form (1006). crossterm's
/// `EnableMouseCapture` also asks for every pointer move (1003), which would flood the loop that
/// takes one event at a time.
const CAPTURE_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const RELEASE_MOUSE: &str = "\x1b[?1006l\x1b[?1002l\x1b[?1000l";
/// The terminal's own cursor is shown only as the text cursor's bar, which Miso blinks itself.
const BAR_CURSOR: SetCursorStyle = SetCursorStyle::SteadyBar;

pub(crate) trait MisoTerminal {
    #[cfg(test)]
    fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn draw_with_height<F>(&mut self, height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>);

    fn size(&self) -> io::Result<(u16, u16)>;

    /// Whether anything was written to the screen since the last call; a terminal that cannot
    /// tell says it was.
    fn take_screen_changed(&mut self) -> bool {
        true
    }

    /// Reports the Program Status to the hosting terminal; a terminal with no host to tell does nothing.
    fn report_status(&mut self, _status: ProgramStatus) -> io::Result<()> {
        Ok(())
    }

    /// Writes a clipboard sequence, which draws nothing. Called between frames, so it cannot land
    /// inside one's output.
    fn write_clipboard(&mut self, _sequence: &str) -> io::Result<()> {
        Err(io::Error::other("this terminal takes no clipboard text"))
    }

    fn restore(&mut self) -> io::Result<()>;
}

/// Whether this thread has the alternate screen, for the panic hook, which runs on the panicking
/// thread and cannot reach the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThreadScreen {
    NotHeld,
    Held,
    /// The hook gave the shell back; the terminal, dropped as the panic unwinds, writes nothing.
    GivenBackOnPanic,
}

thread_local! {
    static THREAD_SCREEN: Cell<ThreadScreen> = const { Cell::new(ThreadScreen::NotHeld) };
}

/// For a panic: gives the shell back at once if this thread holds the alternate screen, and says
/// whether it is the thread that held it.
pub(super) fn give_back_screen_on_panic() -> bool {
    match THREAD_SCREEN.get() {
        ThreadScreen::NotHeld => false,
        ThreadScreen::Held => {
            THREAD_SCREEN.set(ThreadScreen::GivenBackOnPanic);
            // Nothing can be done about a failure here; the report is written whatever it is.
            let _ = restore_terminal_modes();
            true
        }
        ThreadScreen::GivenBackOnPanic => true,
    }
}

/// The real terminal by default; any other `Write` backend lets a test replay the output on a
/// virtual screen.
#[derive(Debug)]
pub(crate) struct RealmTerminal<W: Write = io::Stdout> {
    terminal: Terminal<ScreenBackend<W>>,
    screen: Screen,
    /// The whole screen, the area every frame draws into.
    viewport_area: Rect,
    kbd_enhanced: bool,
    /// Whether the pane is a herdr pane, which takes the Program Status.
    reports_status: bool,
    restored: bool,
}

impl RealmTerminal {
    pub(crate) fn new() -> io::Result<Self> {
        let keyboard = Self::keyboard_enhancement_supported();
        let mut terminal = Self::fullscreen(io::stdout, Screen::REAL, keyboard)?;
        // A failure drops the terminal, which leaves the alternate screen again.
        terminal::enable_raw_mode()?;
        terminal.reports_status = herdr_status::in_herdr();
        Ok(terminal)
    }

    fn keyboard_enhancement_supported() -> bool {
        supports_keyboard_enhancement().unwrap_or(false)
    }
}

impl<W: Write> RealmTerminal<W> {
    /// Takes the alternate screen for the whole run, leaving raw mode to the caller. A step that
    /// fails drops the terminal, so what was done before it is undone.
    pub(super) fn fullscreen(open: fn() -> W, screen: Screen, keyboard: bool) -> io::Result<Self> {
        let (width, height) = (screen.size)().unwrap_or((80, 24));
        let viewport_area = Rect::new(0, 0, width, height);
        let mut this = Self {
            terminal: Terminal::with_options(
                ScreenBackend::new(open(), screen),
                TerminalOptions {
                    viewport: Viewport::Fixed(viewport_area),
                },
            )?,
            screen,
            viewport_area,
            kbd_enhanced: false,
            reports_status: false,
            restored: false,
        };
        THREAD_SCREEN.set(ThreadScreen::Held);
        ratatui::crossterm::execute!(
            this.terminal.backend_mut(),
            EnterAlternateScreen,
            // A terminal that ignores the alternate screen still shows the shell's text.
            Clear(ClearType::All),
            Print(CAPTURE_MOUSE),
            EnableBracketedPaste,
            BAR_CURSOR
        )?;
        // Each screen has its own keyboard flags, so they are pushed after entering this one.
        if keyboard {
            this.kbd_enhanced = true;
            push_keyboard_flags(this.terminal.backend_mut());
        }
        Ok(this)
    }

    fn fit_screen(&mut self) -> io::Result<()> {
        let screen_size = (self.screen.size)().unwrap_or((80, 24));
        let area = Rect::new(0, 0, screen_size.0, screen_size.1);
        if area != self.viewport_area {
            self.viewport_area = area;
            self.terminal.resize(area)?;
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
        // A test draws the whole screen, at the size its screen answers with.
        self.fit_screen()?;
        self.terminal.draw(render)?;
        Ok(())
    }

    fn draw_with_height<F>(&mut self, _height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        // The whole screen is drawn, whatever height was asked for.
        self.fit_screen()?;
        self.terminal.draw(render)?;
        Ok(())
    }

    fn take_screen_changed(&mut self) -> bool {
        self.terminal.backend_mut().take_changed()
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        let size = self
            .terminal
            .size()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok((size.width, size.height))
    }

    fn write_clipboard(&mut self, sequence: &str) -> io::Result<()> {
        let backend = self.terminal.backend_mut();
        Write::write_all(backend, sequence.as_bytes())?;
        Backend::flush(backend)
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
        if THREAD_SCREEN.replace(ThreadScreen::NotHeld) == ThreadScreen::GivenBackOnPanic {
            // Leaving the alternate screen again would move the cursor over the report.
            self.restored = true;
            return Ok(());
        }
        let result = give_back_modes(self.terminal.backend_mut(), self.kbd_enhanced);
        self.restored = true;
        result
    }
}

fn push_keyboard_flags(out: &mut impl Write) {
    let _ = ratatui::crossterm::execute!(
        out,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
}

/// Gives the shell its terminal modes back, whatever state the UI was in, for an exit that skips
/// `restore`: releases the mouse, pops the keyboard-enhancement flags, leaves the alternate
/// screen, then turns off bracketed paste, shows the cursor in the user's own shape and disables
/// raw mode. Every step is attempted; the first error is returned. It touches no `RealmTerminal`
/// state, so a signal handler can call it too.
pub fn restore_terminal_modes() -> io::Result<()> {
    give_back_modes(&mut io::stdout(), true)
}

fn give_back_modes(out: &mut impl Write, pop_keyboard_flags: bool) -> io::Result<()> {
    let mouse = ratatui::crossterm::execute!(out, Print(RELEASE_MOUSE));
    let keyboard = if pop_keyboard_flags {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    } else {
        Ok(())
    };
    let alternate = ratatui::crossterm::execute!(out, LeaveAlternateScreen);
    let paste = ratatui::crossterm::execute!(out, DisableBracketedPaste);
    let shape = ratatui::crossterm::execute!(out, SetCursorStyle::DefaultUserShape);
    let cursor = ratatui::crossterm::execute!(out, ratatui::crossterm::cursor::Show);
    let raw_mode = terminal::disable_raw_mode();
    mouse
        .and(keyboard)
        .and(alternate)
        .and(paste)
        .and(shape)
        .and(cursor)
        .and(raw_mode)
}

impl<W: Write> Drop for RealmTerminal<W> {
    fn drop(&mut self) {
        if let Err(err) = self.restore() {
            tracing::warn!(error = %err, "failed to restore realm terminal during drop");
        }
    }
}

#[cfg(test)]
mod crash_tests;
#[cfg(test)]
mod fullscreen_tests;
