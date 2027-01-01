use std::cell::Cell;
use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};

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

// What Miso holds of the terminal, one bit a mode, and where the hand-over stands. A mode is
// given back by whoever clears its bit, so it is given back once, from any thread.
const ALTERNATE: u8 = 1;
const MOUSE: u8 = 1 << 1;
const PASTE: u8 = 1 << 2;
/// The cursor's shape and whether it shows.
const CURSOR: u8 = 1 << 3;
const KEYBOARD: u8 = 1 << 4;
const RAW: u8 = 1 << 5;
/// Handed to another program; `resume` takes the modes back.
const SUSPENDED: u8 = 1 << 6;
/// Given back for good: no later resume takes a mode. One already taking them is not stopped.
const ENDED: u8 = 1 << 7;
/// What a start takes in one go, and gives back whether or not it got that far.
const SCREEN_MODES: u8 = ALTERNATE | MOUSE | PASTE | CURSOR;

/// The process's own terminal's modes. All held until a start says otherwise, so an exit that
/// cannot tell gives everything back.
static PROCESS_MODES: AtomicU8 = AtomicU8::new(SCREEN_MODES | KEYBOARD | RAW);

/// The terminal's modes and how raw mode, which is not written to the output, is switched.
#[derive(Debug, Clone, Copy)]
struct Tty {
    held: &'static AtomicU8,
    enable_raw: fn() -> io::Result<()>,
    disable_raw: fn() -> io::Result<()>,
    /// Drops what was typed and is not read yet.
    discard_input: fn(),
}

impl Tty {
    const PROCESS: Self = Self {
        held: &PROCESS_MODES,
        enable_raw: terminal::enable_raw_mode,
        disable_raw: terminal::disable_raw_mode,
        discard_input,
    };
}

/// The terminal Miso reads: stdin, or `/dev/tty` when stdin is something else. It is the
/// descriptor crossterm's own input reads, so a wait on it sees the same bytes.
pub(crate) fn process_tty() -> io::Result<File> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        stdin.as_fd().try_clone_to_owned().map(File::from)
    } else {
        File::options().read(true).write(true).open("/dev/tty")
    }
}

/// Drops what the terminal holds that was typed and not read.
fn discard_input() {
    let flushed = process_tty().and_then(|tty| {
        // SAFETY: the descriptor is open.
        match unsafe { libc::tcflush(tty.as_raw_fd(), libc::TCIFLUSH) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    });
    if let Err(error) = flushed {
        tracing::warn!(%error, "failed to drop what was typed for the editor");
    }
}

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

    /// Gives the modes back for another program to use the terminal, until `resume`. If it
    /// fails, Miso keeps the terminal.
    fn suspend(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Takes the modes back after `suspend`; the next frame draws the whole screen.
    fn resume(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()>;
}

thread_local! {
    /// The modes of the alternate screen this thread holds, for the panic hook, which runs on the
    /// panicking thread and cannot reach the terminal.
    static THREAD_SCREEN: Cell<Option<&'static AtomicU8>> = const { Cell::new(None) };
}

/// For a panic: gives the shell back at once if this thread holds the alternate screen, and says
/// whether it is the thread that held it.
pub(super) fn give_back_screen_on_panic() -> bool {
    let Some(held) = THREAD_SCREEN.get() else {
        return false;
    };
    // Nothing can be done about a failure here; the report is written whatever it is.
    let _ = give_back_for_good(&mut io::stdout(), held, terminal::disable_raw_mode);
    true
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
    tty: Tty,
}

impl RealmTerminal {
    pub(crate) fn new() -> io::Result<Self> {
        let keyboard = Self::keyboard_enhancement_supported();
        let mut terminal = Self::take_over(io::stdout, Screen::REAL, keyboard, Tty::PROCESS)?;
        terminal.reports_status = herdr_status::in_herdr();
        Ok(terminal)
    }

    fn keyboard_enhancement_supported() -> bool {
        supports_keyboard_enhancement().unwrap_or(false)
    }

    /// Draws the whole screen, which is all a standalone screen draws. The size is read again, so
    /// a resize draws the whole new screen.
    fn draw_screen<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        // The screen is another program's.
        if self.suspended() {
            return Ok(());
        }
        self.fit_screen()?;
        self.terminal.draw(render)?;
        Ok(())
    }
}

/// The terminal a standalone screen holds for its run, such as the Session Picker's. It takes the
/// same modes the UI takes (the alternate screen, raw mode and the rest), so the shell gets its
/// terminal back from [`StandaloneTerminal::restore`], on drop, from the panic hook, and through
/// [`restore_terminal_modes`] for a process that leaves without unwinding.
pub(crate) struct StandaloneTerminal(RealmTerminal);

impl StandaloneTerminal {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self(RealmTerminal::new()?))
    }

    /// Draws the whole screen, which is what a standalone screen has.
    pub(crate) fn draw<F>(&mut self, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        self.0.draw_screen(render)
    }

    /// Gives the terminal back to the shell. Only the modes still held are given back, so a
    /// second call writes nothing.
    pub(crate) fn restore(&mut self) -> io::Result<()> {
        MisoTerminal::restore(&mut self.0)
    }
}

impl<W: Write> RealmTerminal<W> {
    /// A terminal of its own, with no raw mode, for a test to replay on a virtual screen.
    #[cfg(test)]
    pub(super) fn fullscreen(open: fn() -> W, screen: Screen, keyboard: bool) -> io::Result<Self> {
        let tty = Tty {
            held: Box::leak(Box::default()),
            enable_raw: || Ok(()),
            disable_raw: || Ok(()),
            discard_input: || (),
        };
        Self::take_over(open, screen, keyboard, tty)
    }

    /// Takes the alternate screen and every mode for the whole run. A step that fails drops the
    /// terminal, so what was done before it is undone.
    fn take_over(open: fn() -> W, screen: Screen, keyboard: bool, tty: Tty) -> io::Result<Self> {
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
            kbd_enhanced: keyboard,
            reports_status: false,
            tty,
        };
        tty.held.store(0, SeqCst);
        THREAD_SCREEN.set(Some(tty.held));
        this.take_modes()?;
        Ok(this)
    }

    /// Takes each mode not already held, in one order for a start and a resume.
    fn take_modes(&mut self) -> io::Result<()> {
        let held = self.tty.held;
        let had = held.fetch_or(SCREEN_MODES, SeqCst);
        let out = self.terminal.backend_mut();
        if had & ALTERNATE == 0 {
            ratatui::crossterm::execute!(
                out,
                EnterAlternateScreen,
                // A terminal that ignores the alternate screen still shows the shell's text.
                Clear(ClearType::All)
            )?;
        }
        if had & MOUSE == 0 {
            ratatui::crossterm::execute!(out, Print(CAPTURE_MOUSE))?;
        }
        if had & PASTE == 0 {
            ratatui::crossterm::execute!(out, EnableBracketedPaste)?;
        }
        if had & CURSOR == 0 {
            ratatui::crossterm::execute!(out, BAR_CURSOR)?;
        }
        // Each screen has its own keyboard flags, so they are pushed after entering this one.
        if self.kbd_enhanced && had & KEYBOARD == 0 {
            held.fetch_or(KEYBOARD, SeqCst);
            push_keyboard_flags(out);
        }
        if had & RAW == 0 {
            held.fetch_or(RAW, SeqCst);
            (self.tty.enable_raw)()?;
        }
        Ok(())
    }

    fn suspended(&self) -> bool {
        self.tty.held.load(SeqCst) & SUSPENDED != 0
    }

    fn screen_area(&self) -> Rect {
        let (width, height) = (self.screen.size)().unwrap_or((80, 24));
        Rect::new(0, 0, width, height)
    }

    fn fit_screen(&mut self) -> io::Result<()> {
        let area = self.screen_area();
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
        if self.suspended() {
            return Ok(());
        }
        // A test draws the whole screen, at the size its screen answers with.
        self.fit_screen()?;
        self.terminal.draw(render)?;
        Ok(())
    }

    fn draw_with_height<F>(&mut self, _height: u16, render: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame<'_>),
    {
        // The screen is another program's.
        if self.suspended() {
            return Ok(());
        }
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

    fn suspend(&mut self) -> io::Result<()> {
        // Only this thread suspends and resumes; another can only end the hand-over.
        if self.tty.held.load(SeqCst) & (SUSPENDED | ENDED) != 0 {
            return Ok(());
        }
        self.tty.held.fetch_or(SUSPENDED, SeqCst);
        let out = self.terminal.backend_mut();
        let given = give_back_modes(out, self.tty.held, self.tty.disable_raw);
        if given.is_err()
            && let Err(error) = self.resume()
        {
            tracing::warn!(%error, "failed to take the terminal back after a failed suspend");
        }
        given
    }

    fn resume(&mut self) -> io::Result<()> {
        if self.tty.held.load(SeqCst) & (SUSPENDED | ENDED) != SUSPENDED {
            return Ok(());
        }
        self.tty.held.fetch_and(!SUSPENDED, SeqCst);
        self.take_modes()?;
        // A line typed for the other program and not ended is still in the terminal, and would
        // reach Miso with the next key. Only here: what is typed while Miso starts is its own.
        (self.tty.discard_input)();
        // Whatever the other program left is drawn over: a resize makes the next frame whole.
        // `Terminal::clear` would ask the terminal where its cursor is.
        self.viewport_area = self.screen_area();
        self.terminal.resize(self.viewport_area)
    }

    fn restore(&mut self) -> io::Result<()> {
        THREAD_SCREEN.set(None);
        // After a panic or a hard exit nothing is held, so nothing is written over the report.
        let out = self.terminal.backend_mut();
        give_back_for_good(out, self.tty.held, self.tty.disable_raw)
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
/// raw mode. Only what is still held is given back, so nothing while the terminal is suspended.
/// Every step is attempted; the first error is returned. It touches no `RealmTerminal`, so
/// another thread can call it.
pub fn restore_terminal_modes() -> io::Result<()> {
    give_back_for_good(
        &mut io::stdout(),
        &PROCESS_MODES,
        terminal::disable_raw_mode,
    )
}

fn give_back_for_good(
    out: &mut impl Write,
    held: &AtomicU8,
    disable_raw: fn() -> io::Result<()>,
) -> io::Result<()> {
    held.fetch_or(ENDED, SeqCst);
    give_back_modes(out, held, disable_raw)
}

/// Gives back the modes still held. One that fails stays held, for a later try.
fn give_back_modes(
    out: &mut impl Write,
    held: &AtomicU8,
    disable_raw: fn() -> io::Result<()>,
) -> io::Result<()> {
    let mut first_error = None;
    let mut release = |mode: u8, step: &mut dyn FnMut() -> io::Result<()>| {
        if held.fetch_and(!mode, SeqCst) & mode != 0
            && let Err(error) = step()
        {
            held.fetch_or(mode, SeqCst);
            first_error.get_or_insert(error);
        }
    };
    release(MOUSE, &mut || {
        ratatui::crossterm::execute!(out, Print(RELEASE_MOUSE))
    });
    release(KEYBOARD, &mut || {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    });
    release(ALTERNATE, &mut || {
        ratatui::crossterm::execute!(out, LeaveAlternateScreen)
    });
    release(PASTE, &mut || {
        ratatui::crossterm::execute!(out, DisableBracketedPaste)
    });
    release(CURSOR, &mut || {
        let shape = ratatui::crossterm::execute!(out, SetCursorStyle::DefaultUserShape);
        let shown = ratatui::crossterm::execute!(out, ratatui::crossterm::cursor::Show);
        shape.and(shown)
    });
    release(RAW, &mut || disable_raw());
    first_error.map_or(Ok(()), Err)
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
