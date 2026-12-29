//! The frame clock: one port that waits for terminal input until the next frame is due, then
//! sends the Tick, so waiting for input never delays a frame and a frame never delays input. It
//! beats more slowly while there is neither input nor a busy frame.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ratatui::crossterm::event as crossterm;
use tuirealm::event::{Event, NoUserEvent};
use tuirealm::listener::{Poll, PortError, PortResult};

/// How long without input or a busy frame before the clock rests.
const REST_AFTER: Duration = Duration::from_millis(50);
/// The beat of a resting clock: the longest new output waits to be drawn.
const REST_INTERVAL: Duration = Duration::from_millis(40);
/// Two busy frames this close end a rest. It spans two resting beats, so slow frames still pair, and
/// no two blinks of a cursor or steps of a spinner. A few steps of the start screen's logo, while a
/// click plays it, are this close: they end the rest for a moment.
const BUSY_PAIR: Duration = Duration::from_millis(100);

/// Set by the Runtime for a frame that changed the screen or left work for the next Tick, and
/// taken by the clock, on the listener's thread.
#[derive(Debug, Clone, Default)]
pub(super) struct FrameBusy(Arc<AtomicBool>);

impl FrameBusy {
    pub(super) fn mark(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub(super) fn take(&self) -> bool {
        self.0.swap(false, Ordering::Relaxed)
    }
}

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
    busy: FrameBusy,
    /// When a busy frame was last seen.
    busy_seen: Option<Instant>,
    /// When input last came or a busy frame last kept the clock awake.
    active: Instant,
}

impl<S: InputSource> FrameClock<S> {
    /// The first Tick is due at once.
    pub(super) fn new(source: S, interval: Duration, busy: FrameBusy) -> Self {
        let now = source.now();
        Self {
            source,
            interval,
            due: now,
            busy,
            busy_seen: None,
            active: now,
        }
    }

    /// The Tick, if it is due. The next is due one interval after this one was, so the beat does
    /// not drift; a clock a whole interval behind restarts from now and sends no burst.
    fn tick(&mut self) -> Option<Event<NoUserEvent>> {
        let now = self.source.now();
        if now < self.due {
            return None;
        }
        let resting = |active: Instant| now.saturating_duration_since(active) >= REST_AFTER;
        // One busy frame does not end a rest: an idle screen has one at each blink of its cursor.
        if self.busy.take() {
            let recent = |seen| now.saturating_duration_since(seen) < BUSY_PAIR;
            if !resting(self.active) || self.busy_seen.is_some_and(recent) {
                self.active = now;
            }
            self.busy_seen = Some(now);
        }
        let interval = if resting(self.active) {
            REST_INTERVAL
        } else {
            self.interval
        };
        self.due += interval;
        if self.due <= now {
            self.due = now + interval;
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
            Ok(Some(event)) => {
                // Input ends a rest: what it changes is drawn within one interval.
                self.active = self.source.now();
                self.due = self.due.min(self.active + self.interval);
                Ok(Some(Event::from(event)))
            }
            Ok(None) => Ok(self.tick()),
            // The run ends on any port error; the port is kept so the clock never stops.
            Err(error) => Err(PortError::IntermittentError(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
