//! How long one whole frame of the running UI takes: `frame_or_wake` with a Tick, from the
//! terminal size through the steps and layout to the bytes written. Ignored by default:
//! `cargo test --release --locked -p miso-ui frame_speed -- --ignored --nocapture`

use super::*;
use crate::realm::terminal::Screen;
use miso_core::types::event::LiveDelta;
use miso_core::types::fixture_tool_result;
use miso_ui_store::ui::DisplayMode;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::num::NonZeroU16;

const WIDTH: u16 = 200;
const HEIGHT: u16 = 60;
const SCREEN: (NonZeroU16, NonZeroU16) = (
    NonZeroU16::new(HEIGHT).unwrap(),
    NonZeroU16::new(WIDTH).unwrap(),
);
const WARM_UP: usize = 10;
const FRAMES: usize = 200;
/// The long lines the TypeScript case grows and ends.
const LINES: usize = 20;
const LINE_BYTES: usize = 500;

/// The composer's cursor shows and hides once a period.
const BLINK: Duration = Duration::from_millis(500);

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Keeps what the terminal writes until the frame that wrote it is measured.
struct Sink;

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        OUTPUT.with(|out| out.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A screen of the benchmark's size, whose cursor no frame asks for.
const SINK_SCREEN: Screen = Screen {
    size: || Ok((WIDTH, HEIGHT)),
    cursor: || Ok((0, 0)),
};

/// A Runtime on an open response, the screen its bytes draw, and the frames timed so far.
struct Bench {
    model: Runtime<RealmTerminal<Sink>>,
    clock: FakeClock,
    screen: vt100::Parser,
    response: uuid::Uuid,
    times: Vec<Duration>,
    bytes: Vec<usize>,
}

impl Bench {
    /// A user turn, then a turn of `items` still in `status`.
    fn new(status: TurnStatus, items: Vec<Item>) -> Self {
        OUTPUT.with(|out| out.borrow_mut().clear());
        let terminal = RealmTerminal::fullscreen(|| Sink, SINK_SCREEN, false).unwrap();
        let clock = FakeClock::new();
        let mut opts = RuntimeOpts::test(ThemeName::Default)
            .with_terminal(terminal)
            .with_clock(clock.clock());
        opts.selection_metadata.display_mode = DisplayMode::Fullscreen;
        let mut model = Runtime::new_test(opts).unwrap();
        let mut session = model.publisher.as_ref().unwrap().live.session().clone();
        session.turns_mut_for_test().push(user_turn("Go on."));
        session
            .turns_mut_for_test()
            .push(assistant_turn_with_items(status, items));
        model.publish_unsynced(session);
        Self {
            model,
            clock,
            screen: vt100::Parser::new(SCREEN.0, SCREEN.1, 0),
            response: uuid::Uuid::new_v4(),
            times: Vec::new(),
            bytes: Vec::new(),
        }
    }

    fn streaming(items: Vec<Item>, answer: &str) -> Self {
        let mut bench = Self::new(TurnStatus::Streaming, items);
        bench.stream(answer);
        bench.warm_up();
        bench
    }

    fn stream(&mut self, text: &str) {
        let delta = LiveDelta::TextChunk {
            item_id: self.response,
            text: text.to_owned(),
        };
        self.model.publisher.as_mut().unwrap().stream(delta);
    }

    /// One frame Tick, a frame interval after the last: how long it took and what it wrote.
    fn frame(&mut self) -> (Duration, usize) {
        self.clock.advance(FRAME_INTERVAL);
        let start = Instant::now();
        self.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
        let taken = start.elapsed();
        let written = OUTPUT.with(|out| std::mem::take(&mut *out.borrow_mut()));
        self.screen.process(&written);
        (taken, written.len())
    }

    fn warm_up(&mut self) {
        for _ in 0..WARM_UP {
            self.frame();
        }
    }

    fn timed(&mut self) -> usize {
        let (taken, bytes) = self.frame();
        self.times.push(taken);
        self.bytes.push(bytes);
        bytes
    }

    fn shows(&self, text: &str) {
        let screen = self.screen.screen().contents();
        assert!(screen.contains(text), "no {text:?} in:\n{screen}");
    }

    /// Prints the case's row and returns its p95.
    fn row(&mut self, name: &str) -> Duration {
        let (p50, p95, max) = summary(&mut self.times);
        let (bytes, _, most) = summary(&mut self.bytes);
        println!(
            "{name:<28} {:>6} {:>8.2} {:>8.2} {:>8.2} {bytes:>9} {most:>9}",
            self.times.len(),
            ms(p50),
            ms(p95),
            ms(max),
        );
        p95
    }
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// The median, 95th percentile and worst of `values`.
fn summary<T: Ord + Copy>(values: &mut [T]) -> (T, T, T) {
    values.sort();
    let count = values.len();
    (
        values[count / 2],
        values[count * 95 / 100 - 1],
        values[count - 1],
    )
}

/// At least `lines` source lines of prose, lists, a table and fenced code.
fn markdown(lines: usize) -> String {
    let mut source = String::new();
    let mut section = 0;
    while source.lines().count() < lines {
        section += 1;
        write!(
            source,
            "## Step {section}\n\n\
             The **cache** keeps each finished turn, so only the *open* one is laid out again.\n\n\
             - read `transcript/cache.rs` first\n\
             - then **measure** before changing anything\n\n\
             > A quoted remark about the *frame budget*.\n\n\
             | Stage | Cost |\n|---|---:|\n| parse | 1 ms |\n| wrap | 2 ms |\n\n\
             ```rust\nfn lay_out(&mut self) {{\n    self.laid.get(props)\n}}\n```\n\n"
        )
        .unwrap();
    }
    source
}

/// An open Rust block of numbered lines, until `full` says it is large enough.
fn open_block(mut source: String, full: impl Fn(usize, &str) -> bool) -> String {
    source.push_str("```rust\n");
    let start = source.len();
    let mut line = 0;
    while !full(line, &source[start..]) {
        writeln!(source, "    let value_{line} = compute(input, {line})?;").unwrap();
        line += 1;
    }
    source
}

/// A few characters of code, as update `update` of an open block.
fn chunk(update: usize) -> &'static str {
    ["    le", "t next", " = com", "pute(x", ")?;\n"][update % 5]
}

/// Streams `FRAMES` updates of code into the open block, one per frame.
fn grow(bench: &mut Bench) {
    for update in 0..FRAMES {
        bench.stream(chunk(update));
        assert!(
            bench.timed() > 0,
            "update {update} never reached the screen"
        );
    }
    bench.shows("let next = compute(x)?;");
}

fn finished_card(index: usize) -> Item {
    let result = fixture_tool_result(ToolItemStatus::Completed, "fn main() {}\n".repeat(20));
    Item::Tool(ToolItem::fixture(
        "read",
        format!(r#"{{"path":"src/file_{index}.rs"}}"#),
        ToolItemStatus::Completed,
        Some(result),
    ))
}

#[test]
#[ignore = "benchmark: cargo test --release --locked -p miso-ui frame_speed -- --ignored --nocapture"]
fn a_frame_fits_the_budget() {
    println!(
        "{WIDTH}x{HEIGHT} {:<20} {:>6} {:>8} {:>8} {:>8} {:>9} {:>9}",
        "case (ms)", "frames", "p50", "p95", "max", "p50 bytes", "max bytes"
    );
    let mut worst = Vec::new();

    let answer = Item::Response(ResponseItem::for_test(&markdown(200)));
    let mut idle = Bench::new(TurnStatus::Finalized, vec![answer]);
    idle.warm_up();
    let written = (0..FRAMES).filter(|_| idle.timed() > 0).count();
    // Only the blink writes, which also shows that the Ticks were drawn.
    let elapsed = |frames: usize| FRAME_INTERVAL * u32::try_from(frames).unwrap();
    let blinks = elapsed(WARM_UP + FRAMES).as_millis() / BLINK.as_millis()
        - elapsed(WARM_UP).as_millis() / BLINK.as_millis();
    assert_eq!(written as u128, blinks, "an unchanged frame wrote");
    idle.shows("fn lay_out");
    worst.push(("idle", idle.row("idle, unchanged")));

    let long = open_block(markdown(1_500), |line, _| line == 500);
    let mut answer = Bench::streaming(Vec::new(), &long);
    grow(&mut answer);
    worst.push(("answer", answer.row("2000-line answer streaming")));

    let cards = (0..100).map(finished_card).collect();
    let mut below = Bench::streaming(cards, "Reading is done.\n\n```rust\n");
    grow(&mut below);
    worst.push(("cards", below.row("100 tool cards + streaming")));

    // Short of the 64 KB the highlighter colours by more than the updates add.
    let block = open_block(String::new(), |_, code| code.len() >= 64 * 1024 - 2_048);
    let mut large = Bench::streaming(Vec::new(), &block);
    grow(&mut large);
    worst.push(("block", large.row("open 64 KB code block")));

    // One finished line first, so that the grammar's first use (about 100 ms) is not timed.
    let mut line = Bench::streaming(Vec::new(), "```ts\nconst data: string = \"Zm9v\";\n");
    let (mut ends, mut end_bytes) = (Vec::new(), Vec::new());
    let opening = "const data: string = \"";
    for _ in 0..LINES {
        line.stream(opening);
        line.timed();
        // As base64 reads: no space, and no long run of like characters.
        for _ in 0..(LINE_BYTES - opening.len()).div_ceil(10) {
            line.stream("Zm9vYmFy+/");
            line.timed();
        }
        line.stream("\";\n");
        let (taken, bytes) = line.frame();
        ends.push(taken);
        end_bytes.push(bytes);
    }
    line.shows("\";");
    worst.push(("line", line.row("TS line growing to 500 B")));
    (line.times, line.bytes) = (ends, end_bytes);
    worst.push(("line end", line.row("TS line ending")));

    if !cfg!(debug_assertions) {
        for (case, p95) in worst {
            assert!(p95 < FRAME_INTERVAL, "{case}: p95 {p95:?} is over");
        }
    }
}
