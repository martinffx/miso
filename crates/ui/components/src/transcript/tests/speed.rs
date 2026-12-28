//! How long one streaming update takes to lay out. Ignored by default.

use super::*;
use crate::markdown::HighlightCache;
use std::fmt::Write;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(16);
/// What one update may take of a frame at 120 fps.
const UPDATE: Duration = Duration::from_millis(3);
const UPDATES: usize = 200;
const WIDTH: u16 = 120;
const HEIGHT: u16 = 50;
const FINISHED_ANSWERS: usize = 4;
const OPEN_PROSE_LINES: usize = 1_500;
const OPEN_CODE_LINES: usize = 500;
const LONG_ANSWERS: usize = 40;
const BLOCKS_PER_ANSWER: usize = 5;
const BLOCK_LINES: usize = 40;
/// A block of the rust line just within the 64 KB the highlighter colours.
const LARGE_BLOCK_LINES: usize = 1_450;
/// The lengths that the long-line benchmark grows a line to: one parsed whole when it ends, and
/// one that is not.
const LONG_LINE_BYTES: [usize; 2] = [500, 4_000];
const LONG_LINES: usize = 20;

/// At least `lines` source lines of prose, lists, emphasis, inline code, tables and fenced code.
fn markdown(lines: usize) -> String {
    let mut source = String::new();
    let mut section = 0;
    while source.lines().count() < lines {
        section += 1;
        write!(
            source,
            "## Step {section}\n\n\
             The **cache** keeps each finished turn, so only the *open* one is laid out again \
             when a `TextDelta` arrives. See [the design](https://example.com/design) for why.\n\n\
             - read `transcript/cache.rs` first\n\
             - then **measure** before changing anything\n  \
             - a nested point with `Vec<String>` in it\n\n\
             1. parse the answer\n\
             2. wrap it to the width\n\n\
             > A quoted remark about the *frame budget*.\n\n\
             | Stage | Cost | Where | Notes |\n|---|---:|:---:|---|\n\
             | parse | 1 ms | `markdown.rs` | the **whole** answer, on each update |\n\
             | wrap | 2 ms | `logical.rs` | greedy, by graphemes |\n\
             | colour | 4 ms | `highlight.rs` | finished blocks are kept |\n\
             | lay out | 1 ms | `text.rs` | one entry for each turn |\n\
             | search | 0 ms | `search.rs` | only what changed |\n\
             | draw | 1 ms | `position.rs` | the rows in view |\n\n\
             ```rust\n\
             fn lay_out(&mut self, props: TranscriptProps) -> &TranscriptLayout {{\n    \
                 self.laid.get(props, |props| self.blocks.lay_out(props))\n\
             }}\n\
             ```\n\n"
        )
        .unwrap();
    }
    source
}

/// An open answer that ends inside a code block.
fn open_answer() -> String {
    let mut source = markdown(OPEN_PROSE_LINES);
    source.push_str("```rust\n");
    for line in 0..OPEN_CODE_LINES {
        writeln!(source, "    let value_{line} = compute(input, {line})?;").unwrap();
    }
    source
}

/// One turn: finished answers with a card after each, then the open one.
fn streaming() -> Session {
    let mut items = Vec::new();
    for _ in 0..FINISHED_ANSWERS {
        items.push(says(&markdown(50)));
        items.push(call("read", "a.rs", ToolItemStatus::Completed, "x"));
    }
    items.push(says(&open_answer()));
    session_of(vec![assistant(TurnStatus::Streaming, items)])
}

/// The cost of each update that streams `more(update)` onto item `open` of the only turn, after a
/// first layout.
fn stream(
    session: &mut Session,
    open: usize,
    more: impl Fn(usize) -> String,
) -> (View, Vec<Duration>) {
    let mut view = View::new(HEIGHT);
    view.width = WIDTH;
    view.all(session);
    let times = (0..UPDATES)
        .map(|update| {
            append_text(session, 0, open, &more(update));
            let props = view.props(session);
            let start = Instant::now();
            std::hint::black_box(view.cache.lay_out(props));
            start.elapsed()
        })
        .collect();
    (view, times)
}

#[test]
#[ignore = "benchmark: cargo test --release --locked -p miso-ui-components \
            one_streaming_update_fits_a_frame -- --ignored --nocapture"]
fn one_streaming_update_fits_a_frame() {
    let mut session = streaming();
    // The first use loads the grammars and the theme; run alone, nothing has loaded them yet.
    let start = Instant::now();
    let theme = default_theme().markdown.code_theme;
    HighlightCache::default().highlight("fn a() {}\n", "rust", theme);
    let load = start.elapsed();

    let (mut view, mut times) = stream(&mut session, FINISHED_ANSWERS * 2, |update| {
        format!("    let next_{update} = 0;\n")
    });
    let last = format!("let next_{} = 0;", UPDATES - 1);
    let rows = view.rows(&session, Position::Latest);
    assert!(rows.iter().any(|row| row.contains(&last)), "{rows:?}");

    view.width = WIDTH - 20;
    let props = view.props(&session);
    let start = Instant::now();
    std::hint::black_box(view.cache.lay_out(props));
    let resize = start.elapsed();

    let (median, p95, worst) = summary(&mut times);
    println!(
        "{UPDATES} updates, {} rows: median {median:?}, p95 {p95:?}, max {worst:?}, \
         first use {load:?}, width change {resize:?}",
        view.all(&session).len()
    );
    if !cfg!(debug_assertions) {
        assert!(p95 < UPDATE, "p95 {p95:?} misses {UPDATE:?}");
        // It colours no code again, though the updates did not ask for the finished blocks'.
        assert!(resize < FRAME, "width change {resize:?} misses {FRAME:?}");
    }
}

/// `lines` lines of paragraphs, five to each.
fn prose(lines: usize) -> String {
    (0..lines)
        .map(|line| {
            let end = if line % 5 == 4 { "\n\n" } else { "\n" };
            format!("Line {line} says that the **cache** keeps `every` finished turn.{end}")
        })
        .collect()
}

fn list(items: usize) -> String {
    (0..items)
        .map(|item| format!("- item {item} has some **words** in it\n"))
        .collect()
}

#[test]
#[ignore = "benchmark: cargo test --release --locked -p miso-ui-components \
            other_streaming_updates_fit_a_frame -- --ignored --nocapture"]
fn other_streaming_updates_fit_a_frame() {
    let cards = (0..100).map(|card| {
        let (path, output) = (format!("{card}.rs"), numbered("output", 200));
        call("read", &path, ToolItemStatus::Completed, &output)
    });
    let cards = cards.chain([says(&prose(50))]).collect();
    let code = |lines| format!("```rust\n{}", format!("{}\n", LANGUAGES[0].1).repeat(lines));
    let prose_line = |update: usize| {
        let end = if update % 5 == 4 { "\n\n" } else { " " };
        format!("some *more* words {update}{end}")
    };
    let code_line = |update: usize| format!("    let next_{update} = 0;\n");
    let item = |update: usize| format!("- next {update}\n");
    type More<'a> = &'a dyn Fn(usize) -> String;
    let cases: [(&str, Vec<Item>, More<'_>, bool); 4] = [
        (
            "2,000 lines of prose",
            vec![says(&prose(2_000))],
            &prose_line,
            true,
        ),
        ("100 tool cards", cards, &prose_line, true),
        (
            "a 64 KB code block",
            vec![says(&code(1_350))],
            &code_line,
            true,
        ),
        // One block, so all of it is drawn again.
        (
            "a list of 2,000 items",
            vec![says(&list(2_000))],
            &item,
            false,
        ),
    ];
    let mut missed = Vec::new();
    for (name, items, more, fits) in cases {
        let open = items.len() - 1;
        let mut session = session_of(vec![assistant(TurnStatus::Streaming, items)]);
        let (_, mut times) = stream(&mut session, open, more);
        let (median, p95, worst) = summary(&mut times);
        println!("{name}: median {median:?}, p95 {p95:?}, max {worst:?}");
        if fits && p95 >= UPDATE {
            missed.push(name);
        }
    }
    if !cfg!(debug_assertions) {
        assert!(missed.is_empty(), "over {UPDATE:?}: {missed:?}");
    }
}

/// The median, 95th percentile and worst of `times`.
fn summary(times: &mut [Duration]) -> (Duration, Duration, Duration) {
    times.sort();
    let count = times.len();
    (
        times[count / 2],
        times[count * 95 / 100 - 1],
        times[count - 1],
    )
}

/// Each language with the start of a line that holds a long string.
const STRINGS: [(&str, &str); 4] = [
    ("js", "const data = \""),
    ("ts", "const data: string = \""),
    ("cs", "var data = \""),
    ("rust", "let data = \""),
];

#[test]
#[ignore = "benchmark: cargo test --release --locked -p miso-ui-components \
            a_long_code_line_fits_a_frame -- --ignored --nocapture"]
fn a_long_code_line_fits_a_frame() {
    // As base64 reads: no space, and no long run of like characters.
    let chunk = "Zm9vYmFy+/";
    for (language, opening) in STRINGS {
        for length in LONG_LINE_BYTES {
            let mut growing = Vec::new();
            let mut ending = Vec::new();
            // Each line in a block of its own, so that none is coloured before it is timed.
            for _ in 0..LONG_LINES {
                let open = says(&format!("```{language}\n{opening}"));
                let mut session = session_of(vec![assistant(TurnStatus::Streaming, vec![open])]);
                let mut view = View::new(HEIGHT);
                view.width = WIDTH;
                view.all(&session);

                let mut update = |text: &str| {
                    append_text(&mut session, 0, 0, text);
                    let props = view.props(&session);
                    let start = Instant::now();
                    std::hint::black_box(view.cache.lay_out(props));
                    start.elapsed()
                };
                for _ in 0..(length - opening.len()).div_ceil(chunk.len()) {
                    growing.push(update(chunk));
                }
                ending.push(update("\";\n"));
                let rows = view.rows(&session, Position::Latest);
                assert!(rows.iter().any(|row| row.contains("\";")), "{rows:?}");
            }

            for (kind, times) in [("growing", &mut growing), ("ending", &mut ending)] {
                let (median, p95, worst) = summary(times);
                println!(
                    "{language} to {length} bytes, {kind}: {} updates: median {median:?}, \
                     p95 {p95:?}, max {worst:?}",
                    times.len()
                );
                if !cfg!(debug_assertions) && kind == "growing" {
                    assert!(p95 < FRAME, "{language}: p95 {p95:?} misses {FRAME:?}");
                }
            }
        }
    }
}

/// Each language with a line of it.
const LANGUAGES: [(&str, &str); 4] = [
    ("rust", "    let value = compute(input, 42)?; // note"),
    ("python", "    value = compute(data, 42)  # note"),
    ("json", r#"    "key": [1, 2.5, true, null, "text"],"#),
    ("bash", r#"echo "$HOME/${name:-none}" | grep -c x # note"#),
];

fn fence((language, line): (&str, &str), lines: usize) -> String {
    format!(
        "```{language}\n{}```\n\n",
        format!("{line}\n").repeat(lines)
    )
}

/// How long a first layout takes, with its rows.
fn first_layout(session: &Session) -> (Duration, usize) {
    let mut view = View::new(HEIGHT);
    view.width = WIDTH;
    let props = view.props(session);
    let start = Instant::now();
    std::hint::black_box(view.cache.lay_out(props));
    let taken = start.elapsed();
    (taken, view.all(session).len())
}

#[test]
#[ignore = "benchmark: cargo test --release --locked -p miso-ui-components \
            a_first_layout_colours_every_block -- --ignored --nocapture"]
fn a_first_layout_colours_every_block() {
    // Loads each grammar and the theme, which happens once in a process.
    for language in LANGUAGES {
        first_layout(&session_of(vec![answer(&fence(language, 1))]));
    }
    let turns = (0..LONG_ANSWERS)
        .map(|turn| {
            let blocks = (0..BLOCKS_PER_ANSWER)
                .map(|block| fence(LANGUAGES[(turn + block) % LANGUAGES.len()], BLOCK_LINES))
                .collect::<String>();
            answer(&blocks)
        })
        .collect();
    let (long, long_rows) = first_layout(&session_of(turns));
    let source = fence(LANGUAGES[0], LARGE_BLOCK_LINES);
    let (large, large_rows) = first_layout(&session_of(vec![answer(&source)]));

    println!(
        "cold layout: {LONG_ANSWERS} answers, {long_rows} rows: {long:?}; \
         one {LARGE_BLOCK_LINES}-line rust block of {} bytes, {large_rows} rows: {large:?}",
        source.len()
    );
}
