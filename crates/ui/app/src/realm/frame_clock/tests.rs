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
    let fake = Fake::new();
    (fake.clone(), FrameClock::new(fake, INTERVAL))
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
    fake.pass(105);

    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 105);
    assert_eq!(next(&mut clock), Event::Tick);
    assert_eq!(fake.ms(), 115);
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
