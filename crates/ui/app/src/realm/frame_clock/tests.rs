use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tuirealm::event::{Key, KeyEvent};

const INTERVAL: Duration = Duration::from_millis(10);

#[derive(Default)]
struct Script {
    elapsed: Duration,
    /// What arrives, and when.
    input: VecDeque<(Duration, io::Result<crossterm::Event>)>,
}

/// Input and time that move only when the clock waits or the test says so.
#[derive(Clone)]
struct Fake {
    start: Instant,
    script: Arc<Mutex<Script>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            script: Arc::default(),
        }
    }

    fn arrives(&self, at: u64, item: io::Result<crossterm::Event>) {
        let at = Duration::from_millis(at);
        self.script.lock().unwrap().input.push_back((at, item));
    }

    /// Time passes away from the clock, as while the worker is held up.
    fn pass(&self, ms: u64) {
        self.script.lock().unwrap().elapsed += Duration::from_millis(ms);
    }

    fn ms(&self) -> u128 {
        self.script.lock().unwrap().elapsed.as_millis()
    }
}

impl InputSource for Fake {
    fn now(&self) -> Instant {
        self.start + self.script.lock().unwrap().elapsed
    }

    fn read(&mut self, wait: Duration) -> io::Result<Option<crossterm::Event>> {
        let mut script = self.script.lock().unwrap();
        let until = script.elapsed + wait;
        match script.input.front() {
            Some((at, _)) if *at <= until => {
                let at = *at;
                script.elapsed = script.elapsed.max(at);
                script.input.pop_front().unwrap().1.map(Some)
            }
            _ => {
                script.elapsed = until;
                Ok(None)
            }
        }
    }
}

fn clock() -> (Fake, FrameClock<Fake>) {
    let (fake, clock, _) = clock_with_busy();
    (fake, clock)
}

fn clock_with_busy() -> (Fake, FrameClock<Fake>, FrameBusy) {
    let fake = Fake::new();
    let busy = FrameBusy::default();
    let clock = FrameClock::new(fake.clone(), INTERVAL, busy.clone());
    (fake, clock, busy)
}

/// Polls up to the Tick sent at `ms`.
fn tick_until(fake: &Fake, clock: &mut FrameClock<Fake>, ms: u128) {
    while next(clock) != Event::Tick || fake.ms() < ms {}
    assert_eq!(fake.ms(), ms);
}

fn tick_times(fake: &Fake, clock: &mut FrameClock<Fake>, count: usize) -> Vec<u128> {
    (0..count)
        .map(|_| {
            assert_eq!(next(clock), Event::Tick);
            fake.ms()
        })
        .collect()
}

fn key(ch: char) -> io::Result<crossterm::Event> {
    let code = crossterm::KeyCode::Char(ch);
    Ok(crossterm::Event::Key(crossterm::KeyEvent::from(code)))
}

fn pressed(ch: char) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent::from(Key::Char(ch)))
}

fn next(clock: &mut FrameClock<Fake>) -> Event<NoUserEvent> {
    clock.poll().unwrap().expect("the clock sends something")
}

#[test]
fn ticks_keep_a_steady_beat_however_late_each_poll_is() {
    let (fake, mut clock) = clock();
    let mut ticks = Vec::new();
    for _ in 0..5 {
        assert_eq!(next(&mut clock), Event::Tick);
        ticks.push(fake.ms());
        fake.pass(3);
    }

    assert_eq!(ticks, [0, 10, 20, 30, 40]);
}

#[test]
fn input_is_returned_as_it_arrives_without_moving_the_beat() {
    let (fake, mut clock) = clock();
    fake.arrives(2, key('a'));
    assert_eq!(next(&mut clock), Event::Tick);

    assert_eq!(next(&mut clock), pressed('a'));
    assert_eq!(fake.ms(), 2);
    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 10);
}

#[test]
fn a_flood_of_input_does_not_starve_the_ticks() {
    let (fake, mut clock) = clock();
    for _ in 0..40 {
        fake.arrives(0, key('a'));
    }
    let mut ticks = Vec::new();
    let mut keys = 0;
    while keys < 40 {
        match next(&mut clock) {
            Event::Tick => ticks.push(fake.ms()),
            _ => {
                keys += 1;
                fake.pass(1);
            }
        }
    }

    assert_eq!(ticks, [0, 10, 20, 30]);
}

#[test]
fn a_long_stall_sends_one_tick_and_restarts_the_beat_from_then() {
    let (fake, mut clock) = clock();
    next(&mut clock);
    fake.pass(45);

    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 45);
    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 55);
}

#[test]
fn a_failing_input_source_is_reported_and_the_clock_carries_on() {
    let (fake, mut clock) = clock();
    fake.arrives(1, Err(io::Error::other("gone")));
    next(&mut clock);

    assert_eq!(
        clock.poll(),
        Err(PortError::IntermittentError("gone".to_string()))
    );
    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 10);
}

#[test]
fn the_clock_rests_once_no_frame_has_been_busy_for_50_ms() {
    let (fake, mut clock) = clock();
    tick_until(&fake, &mut clock, 40);

    assert_eq!(tick_times(&fake, &mut clock, 3), [50, 90, 130]);
}

#[test]
fn a_busy_frame_keeps_the_clock_from_resting() {
    let (fake, mut clock, busy) = clock_with_busy();
    for _ in 0..50 {
        busy.mark();
        next(&mut clock);
    }

    assert_eq!(fake.ms(), 490);
}

#[test]
fn a_resting_beat_stays_steady_however_late_each_poll_is() {
    let (fake, mut clock) = clock();
    tick_until(&fake, &mut clock, 50);
    let mut ticks = Vec::new();
    for _ in 0..3 {
        fake.pass(3);
        ticks.extend(tick_times(&fake, &mut clock, 1));
    }

    assert_eq!(ticks, [90, 130, 170]);
}

#[test]
fn input_ends_the_rest_with_the_next_tick_one_interval_later() {
    let (fake, mut clock) = clock();
    fake.arrives(60, key('a'));
    tick_until(&fake, &mut clock, 50);

    assert_eq!(next(&mut clock), pressed('a'));
    assert_eq!(fake.ms(), 60);
    assert_eq!(tick_times(&fake, &mut clock, 3), [70, 80, 90]);
}

#[test]
fn input_never_puts_off_a_tick_that_is_due_sooner() {
    let (fake, mut clock) = clock();
    fake.arrives(85, key('a'));
    tick_until(&fake, &mut clock, 50);

    assert_eq!(next(&mut clock), pressed('a'));
    assert_eq!(tick_times(&fake, &mut clock, 2), [90, 100]);
}

#[test]
fn a_lone_busy_frame_does_not_end_the_rest() {
    let (fake, mut clock, busy) = clock_with_busy();
    tick_until(&fake, &mut clock, 50);
    busy.mark();

    assert_eq!(tick_times(&fake, &mut clock, 3), [90, 130, 170]);
}

#[test]
fn two_busy_frames_close_together_end_the_rest_without_a_burst() {
    let (fake, mut clock, busy) = clock_with_busy();
    tick_until(&fake, &mut clock, 50);
    busy.mark();
    assert_eq!(tick_times(&fake, &mut clock, 1), [90]);
    busy.mark();

    assert_eq!(tick_times(&fake, &mut clock, 4), [130, 140, 150, 160]);
}

#[test]
fn frames_slower_than_the_beat_end_the_rest() {
    let (fake, mut clock, busy) = clock_with_busy();
    tick_until(&fake, &mut clock, 50);
    // A frame starts on a Tick, unless one is still drawing, and marks as it ends 40 ms later.
    let mut ends = None;
    while fake.ms() < 400 {
        assert_eq!(next(&mut clock), Event::Tick);
        if ends.is_some_and(|ends| fake.ms() >= ends) {
            busy.mark();
            ends = None;
        }
        ends.get_or_insert(fake.ms() + 40);
    }
    let from = fake.ms();

    assert_eq!(
        tick_times(&fake, &mut clock, 3),
        [from + 10, from + 20, from + 30]
    );
}

#[test]
fn a_lone_change_every_250_ms_leaves_the_clock_resting() {
    let (fake, mut clock, busy) = clock_with_busy();
    tick_until(&fake, &mut clock, 50);
    let mut ticks = 0;
    for change in 1..=8 {
        while fake.ms() < 50 + change * 250 {
            next(&mut clock);
            ticks += 1;
        }
        busy.mark();
    }

    // Two seconds of 40 ms beats.
    assert!((50..=52).contains(&ticks), "{ticks} ticks");
}
