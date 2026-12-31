//! The frame clock: one port that waits for terminal input until the next frame is due, then
//! sends the Tick, so waiting for input never delays a frame and a frame never delays input. It
//! beats more slowly while there is neither input nor a busy frame.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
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
/// The longest a pause waits for the read in progress: a read waits at most `REST_INTERVAL`, so
/// one that takes this long is stuck.
const PAUSE_LIMIT: Duration = Duration::from_millis(500);
/// How long the input must be quiet for what a pause left over to be all read. More than a poll
/// of no time, which stops at a terminal's reply without reading what follows it.
const DRAIN_QUIET: Duration = Duration::from_millis(10);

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Input {
    #[default]
    Open,
    Paused,
    /// Resumed: what is waiting was not typed for Miso and is read and dropped first.
    Stale,
}

#[derive(Debug, Default)]
struct Gate {
    input: Input,
    /// Reads in progress.
    reading: usize,
}

/// Stops the input thread reading the terminal while another program has it.
#[derive(Debug, Clone, Default)]
pub(super) struct InputGate(Arc<(Mutex<Gate>, Condvar)>);

impl InputGate {
    /// Returns once no read is in progress; none starts until `resume`. Fails, leaving input as
    /// it was, if the read in progress does not end.
    pub(super) fn pause(&self) -> io::Result<()> {
        let mut gate = self.lock();
        let before = std::mem::replace(&mut gate.input, Input::Paused);
        let (mut gate, waited) = self
            .0
            .1
            .wait_timeout_while(gate, PAUSE_LIMIT, |gate| gate.reading > 0)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            gate.input = before;
            return Err(io::Error::other("the terminal's input did not stop"));
        }
        Ok(())
    }

    /// Reads again, first dropping what arrived meanwhile. Call it once the terminal is in raw
    /// mode. Events already sent to the Application are not the gate's to drop: the caller
    /// restarts its listener.
    pub(super) fn resume(&self) {
        let mut gate = self.lock();
        if gate.input == Input::Paused {
            gate.input = Input::Stale;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Gate> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Leave to read, unless paused.
    fn enter(&self) -> Option<Reading<'_>> {
        let mut gate = self.lock();
        if gate.input == Input::Paused {
            return None;
        }
        let stale = std::mem::take(&mut gate.input) == Input::Stale;
        gate.reading += 1;
        Some(Reading { gate: self, stale })
    }
}

/// One read in progress; ends when dropped, by a panic too.
struct Reading<'a> {
    gate: &'a InputGate,
    stale: bool,
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.gate.lock().reading -= 1;
        self.gate.0.1.notify_all();
    }
}

/// A source behind an [`InputGate`].
pub(super) struct Gated<S> {
    source: S,
    gate: InputGate,
}

impl<S> Gated<S> {
    pub(super) fn new(source: S, gate: InputGate) -> Self {
        Self { source, gate }
    }
}

impl<S: InputSource> InputSource for Gated<S> {
    fn now(&self) -> Instant {
        self.source.now()
    }

    fn read(&mut self, wait: Duration) -> io::Result<Option<crossterm::Event>> {
        let Some(reading) = self.gate.enter() else {
            std::thread::sleep(wait);
            return Ok(None);
        };
        if reading.stale {
            while self.source.read(DRAIN_QUIET)?.is_some() {}
        }
        self.source.read(wait)
    }
}

/// Whether `event` is a key press with a modifier that converting it would drop, which would
/// make Super+Enter an Enter.
fn has_dropped_modifier(event: &crossterm::Event) -> bool {
    use crossterm::KeyModifiers as Modifiers;
    let dropped = Modifiers::SUPER | Modifiers::HYPER | Modifiers::META;
    matches!(event, crossterm::Event::Key(key) if key.modifiers.intersects(dropped))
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
            Ok(Some(event)) if has_dropped_modifier(&event) => Ok(self.tick()),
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
