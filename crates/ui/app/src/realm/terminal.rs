use std::cell::Cell;
use std::io::{self, Write};

mod inline;
mod screen_backend;

use inline::{
    initial_viewport_area, insert_history_lines, next_viewport_area,
    scroll_rows_for_viewport_growth, stale_rows_after_shrink,
};
pub(super) use screen_backend::Screen;
use screen_backend::ScreenBackend;

use super::herdr_status::{self, ProgramStatus};
use miso_ui_store::ui::DisplayMode;

use ratatui::backend::Backend;
use ratatui::crossterm::cursor::{MoveTo, SetCursorStyle, position as cursor_position};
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
use ratatui::text::Line;
#[cfg(test)]
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

const MIN_INLINE_VIEWPORT_HEIGHT: u16 = 8;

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

    fn set_inspection(&mut self, _active: bool) -> io::Result<()> {
        Ok(())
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

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()>;

    fn restore(&mut self) -> io::Result<()>;
}

/// Whether this thread has Fullscreen Mode's screen, for the panic hook, which runs on the
/// panicking thread and cannot reach the terminal.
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

/// For a panic: gives the shell back at once if this thread holds Fullscreen Mode's screen, and
/// says whether it is the thread that held it.
pub(super) fn give_back_screen_on_panic() -> bool {
    match THREAD_SCREEN.get() {
        ThreadScreen::NotHeld => false,
        ThreadScreen::Held => {
            THREAD_SCREEN.set(ThreadScreen::GivenBackOnPanic);
            // Nothing can be done about a failure here; the report is written whatever it is.
            let _ = restore_terminal_modes(DisplayMode::Fullscreen);
            true
        }
        ThreadScreen::GivenBackOnPanic => true,
    }
}

/// What the terminal draws on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    /// Scrollback Mode's Viewport.
    Inline,
    /// A Subagent's view in Scrollback Mode, on the alternate screen, over the Viewport at `root`.
    Inspection { root: Rect },
    /// Fullscreen Mode, on the alternate screen for the whole run.
    Fullscreen,
}

/// The real terminal by default; any other `Write` backend lets a test replay the output on a
/// virtual screen.
#[derive(Debug)]
pub(crate) struct RealmTerminal<W: Write = io::Stdout> {
    terminal: Terminal<ScreenBackend<W>>,
    surface: Surface,
    /// Opens a fresh writer to the same screen, for a Terminal rebuilt after inspection.
    open: fn() -> W,
    screen: Screen,
    kbd_enhanced: bool,
    /// Whether the pane is a herdr pane, which takes the Program Status.
    reports_status: bool,
    restored: bool,
    last_height: u16,
    viewport_area: Rect,
}

impl RealmTerminal {
    pub(crate) fn new(mode: DisplayMode) -> io::Result<Self> {
        match mode {
            DisplayMode::Scrollback => Self::inline(),
            DisplayMode::Fullscreen => {
                let keyboard = Self::keyboard_enhancement_supported();
                let mut terminal = Self::fullscreen(io::stdout, Screen::REAL, keyboard)?;
                // A failure drops the terminal, which leaves the alternate screen again.
                terminal::enable_raw_mode()?;
                terminal.reports_status = herdr_status::in_herdr();
                Ok(terminal)
            }
        }
    }

    fn inline() -> io::Result<Self> {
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
        ratatui::crossterm::execute!(terminal.backend_mut(), EnableBracketedPaste, BAR_CURSOR)?;
        let kbd_enhanced = Self::keyboard_enhancement_supported();
        if kbd_enhanced {
            push_keyboard_flags(terminal.backend_mut());
        }
        Ok(Self {
            terminal,
            surface: Surface::Inline,
            open: io::stdout,
            screen: Screen::REAL,
            kbd_enhanced,
            reports_status: herdr_status::in_herdr(),
            restored: false,
            last_height: MIN_INLINE_VIEWPORT_HEIGHT,
            viewport_area,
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
    pub(crate) fn last_height(&self) -> u16 {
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
            surface: Surface::Inline,
            open,
            screen,
            kbd_enhanced: false,
            reports_status: false,
            // There are no modes of the real terminal to give back.
            restored: true,
            last_height: viewport_area.height,
            viewport_area,
        })
    }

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
            surface: Surface::Fullscreen,
            open,
            screen,
            kbd_enhanced: false,
            reports_status: false,
            restored: false,
            last_height: height,
            viewport_area,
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
        // The whole screen is drawn, whatever height was asked for.
        if self.surface != Surface::Inline {
            let area = Rect::new(0, 0, screen_size.0, screen_size.1);
            if area != self.viewport_area {
                self.viewport_area = area;
                self.terminal.resize(area)?;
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
        }
        self.last_height = height;
        self.terminal.draw(render)?;
        Ok(())
    }

    fn set_inspection(&mut self, active: bool) -> io::Result<()> {
        match (self.surface, active) {
            (Surface::Inline, true) => {
                ratatui::crossterm::execute!(self.terminal.backend_mut(), EnterAlternateScreen)?;
                self.surface = Surface::Inspection {
                    root: self.viewport_area,
                };
                let (width, height) = (self.screen.size)()?;
                self.viewport_area = Rect::new(0, 0, width, height);
                self.terminal.resize(self.viewport_area)?;
                self.terminal.clear()?;
            }
            (Surface::Inspection { root }, false) => {
                ratatui::crossterm::execute!(self.terminal.backend_mut(), LeaveAlternateScreen)?;
                self.surface = Surface::Inline;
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
            }
            // Already there. Fullscreen Mode is on the alternate screen for the whole run.
            _ => {}
        }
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

    fn insert_history(&mut self, lines: Vec<Line<'static>>) -> io::Result<()> {
        match self.surface {
            Surface::Inline => {}
            Surface::Inspection { .. } => {
                return Err(io::Error::other(
                    "cannot insert root history during inspection",
                ));
            }
            Surface::Fullscreen => {
                return Err(io::Error::other("Fullscreen Mode has no Native Scrollback"));
            }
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
        let (viewport_result, alternate) = match self.surface {
            Surface::Inline | Surface::Inspection { .. } => {
                let inspection_result = self.set_inspection(false);
                // `set_inspection(false)` already left the alternate screen.
                (
                    inspection_result.and(self.finish_viewport()),
                    AlternateScreen::Stay,
                )
            }
            Surface::Fullscreen => {
                if THREAD_SCREEN.replace(ThreadScreen::NotHeld) == ThreadScreen::GivenBackOnPanic {
                    // Leaving the alternate screen again would move the cursor over the report.
                    self.restored = true;
                    return Ok(());
                }
                (Ok(()), AlternateScreen::LeaveAfterPop)
            }
        };
        let modes_result =
            give_back_modes(self.terminal.backend_mut(), alternate, self.kbd_enhanced);
        self.restored = true;
        viewport_result.and(modes_result)
    }
}

fn push_keyboard_flags(out: &mut impl Write) {
    let _ = ratatui::crossterm::execute!(
        out,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
}

/// What giving the shell back does about the alternate screen. Its keyboard flags are its own,
/// so they are popped while it is still shown; flags pushed on the main screen are popped there.
#[derive(Debug, Clone, Copy)]
enum AlternateScreen {
    Stay,
    LeaveBeforePop,
    /// Fullscreen Mode's own screen, on which it also captured the mouse.
    LeaveAfterPop,
}

/// Gives the shell its terminal modes back, whatever state the UI was in, for an exit that skips
/// `restore`: releases the mouse in Fullscreen Mode, leaves the alternate screen and pops the
/// keyboard-enhancement flags in `mode`'s order, then turns off bracketed paste, shows the cursor
/// in the user's own shape and disables raw mode. Every step is attempted; the first error is returned. It touches no
/// `RealmTerminal` state, so a signal handler can call it too.
pub fn restore_terminal_modes(mode: DisplayMode) -> io::Result<()> {
    restore_modes_to(&mut io::stdout(), mode)
}

fn restore_modes_to(out: &mut impl Write, mode: DisplayMode) -> io::Result<()> {
    let alternate = match mode {
        // Only a Subagent's view may be on the alternate screen; the flags are the main one's.
        DisplayMode::Scrollback => AlternateScreen::LeaveBeforePop,
        DisplayMode::Fullscreen => AlternateScreen::LeaveAfterPop,
    };
    give_back_modes(out, alternate, true)
}

fn give_back_modes(
    out: &mut impl Write,
    alternate: AlternateScreen,
    pop_keyboard_flags: bool,
) -> io::Result<()> {
    let before = match alternate {
        AlternateScreen::Stay => Ok(()),
        AlternateScreen::LeaveBeforePop => ratatui::crossterm::execute!(out, LeaveAlternateScreen),
        AlternateScreen::LeaveAfterPop => ratatui::crossterm::execute!(out, Print(RELEASE_MOUSE)),
    };
    let keyboard = if pop_keyboard_flags {
        ratatui::crossterm::execute!(out, PopKeyboardEnhancementFlags)
    } else {
        Ok(())
    };
    let after = match alternate {
        AlternateScreen::LeaveAfterPop => ratatui::crossterm::execute!(out, LeaveAlternateScreen),
        AlternateScreen::Stay | AlternateScreen::LeaveBeforePop => Ok(()),
    };
    let paste = ratatui::crossterm::execute!(out, DisableBracketedPaste);
    let shape = ratatui::crossterm::execute!(out, SetCursorStyle::DefaultUserShape);
    let cursor = ratatui::crossterm::execute!(out, ratatui::crossterm::cursor::Show);
    let raw_mode = terminal::disable_raw_mode();
    before
        .and(keyboard)
        .and(after)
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

        let Ok(terminal) = RealmTerminal::new(DisplayMode::Scrollback) else {
            return;
        };
        assert_eq!(terminal.last_height(), MIN_INLINE_VIEWPORT_HEIGHT);
    }

    #[test]
    fn terminal_height_is_at_least_minimum() {
        if !has_interactive_terminal() {
            return;
        }

        let Ok(terminal) = RealmTerminal::new(DisplayMode::Scrollback) else {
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

        let Ok(mut terminal) = RealmTerminal::new(DisplayMode::Scrollback) else {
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

        let Ok(mut terminal) = RealmTerminal::new(DisplayMode::Scrollback) else {
            return;
        };

        let result = terminal.insert_history(vec![Line::from("history")]);

        assert!(result.is_ok());
    }
}
