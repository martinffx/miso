//! The frame clock: one port that waits for terminal input until the next frame is due, then
//! sends the Tick, so waiting for input never delays a frame and a frame never delays input.

use std::io;
use std::time::{Duration, Instant};

use ratatui::crossterm::event as crossterm;
use tuirealm::event::{Event, NoUserEvent};
use tuirealm::listener::{Poll, PortError, PortResult};

/// Where the clock reads the time and the terminal's input.
pub(super) trait InputSource: Send {
    fn now(&self) -> Instant;

    /// Waits up to `wait` for the next event; `None` if none came.
    fn read(&mut self, wait: Duration) -> io::Result<Option<crossterm::Event>>;
}

/// The process's own terminal.
pub(super) struct TerminalInput;

impl InputSource for TerminalInput {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn read(&mut self, wait: Duration) -> io::Result<Option<crossterm::Event>> {
        if crossterm::poll(wait)? {
            crossterm::read().map(Some)
        } else {
            Ok(None)
        }
    }
}

/// Polled without pause: `poll` does the waiting.
pub(super) struct FrameClock<S> {
    source: S,
    interval: Duration,
    /// When the next Tick is due.
    due: Instant,
}

impl<S: InputSource> FrameClock<S> {
    /// The first Tick is due at once.
    pub(super) fn new(source: S, interval: Duration) -> Self {
        let due = source.now();
        Self {
            source,
            interval,
            due,
        }
    }

    /// The Tick, if it is due. The next is due one interval after this one was, so the beat does
    /// not drift; a clock a whole interval behind restarts from now and sends no burst.
    fn tick(&mut self) -> Option<Event<NoUserEvent>> {
        let now = self.source.now();
        if now < self.due {
            return None;
        }
        self.due += self.interval;
        if self.due <= now {
            self.due = now + self.interval;
        }
        Some(Event::Tick)
    }
}

impl<S: InputSource> Poll<NoUserEvent> for FrameClock<S> {
    /// A due Tick goes before waiting input, so that a flood of input cannot stop the drawing.
    fn poll(&mut self) -> PortResult<Option<Event<NoUserEvent>>> {
        if let Some(tick) = self.tick() {
            return Ok(Some(tick));
        }
        let wait = self.due.saturating_duration_since(self.source.now());
        match self.source.read(wait) {
            Ok(Some(event)) => Ok(Some(Event::from(event))),
            Ok(None) => Ok(self.tick()),
            // The run ends on any port error; the port is kept so the clock never stops.
            Err(error) => Err(PortError::IntermittentError(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
