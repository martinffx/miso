//! Drives a `RealmTerminal` over a `vt100` screen with scrollback, the way a real terminal
//! would show its output, to pin where main's live area lands after a Subagent's view.

use super::*;
use std::cell::RefCell;
use std::num::NonZeroU16;

const WIDTH: u16 = 40;
const HEIGHT: u16 = 10;

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// A writer to the thread's pending output, which the test pumps into the virtual screen.
struct Pipe;

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        OUTPUT.with(|out| out.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn open_pipe() -> Pipe {
    Pipe
}

fn fixed_size() -> io::Result<(u16, u16)> {
    Ok((WIDTH, HEIGHT))
}

/// The cursor is only read to be put back, so where it is does not matter.
fn any_cursor() -> io::Result<(u16, u16)> {
    Ok((0, 0))
}

const SCREEN: Screen = Screen {
    size: fixed_size,
    cursor: any_cursor,
};

/// A terminal of `HEIGHT` rows with a few lines of history and `live` rows reserved at the bottom,
/// as startup leaves them.
struct Replay {
    parser: vt100::Parser,
    terminal: RealmTerminal<Pipe>,
}

impl Replay {
    fn new(live: u16) -> Self {
        Self::after(12, live)
    }

    /// `lines` of history, then `live` rows reserved under them.
    fn after(lines: u16, live: u16) -> Self {
        OUTPUT.with(|out| out.borrow_mut().clear());
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(HEIGHT).unwrap(),
            NonZeroU16::new(WIDTH).unwrap(),
            100,
        );
        for line in 0..lines {
            parser.process(format!("history {line:02}\r\n").as_bytes());
        }
        parser.process("\r\n".repeat(usize::from(live) - 1).as_bytes());
        let area = Rect::new(0, lines.min(HEIGHT - live), WIDTH, live);
        let terminal = RealmTerminal::over(open_pipe, SCREEN, area).unwrap();
        Self { parser, terminal }
    }

    /// Shows what the terminal has written so far.
    fn pump(&mut self) {
        let bytes = OUTPUT.with(|out| std::mem::take(&mut *out.borrow_mut()));
        self.parser.process(&bytes);
    }

    fn draw_main(&mut self, height: u16) {
        self.terminal
            .draw_with_height(height, |frame| {
                let area = frame.area();
                let rows = (0..area.height)
                    .map(|row| {
                        if row + 1 == area.height {
                            Line::from("FOOTER")
                        } else {
                            Line::from(format!("live {row}"))
                        }
                    })
                    .collect::<Vec<_>>();
                frame.render_widget(Paragraph::new(rows), area);
            })
            .unwrap();
        self.pump();
    }

    fn draw_inspector(&mut self) {
        self.terminal
            .draw_with_height(HEIGHT, |frame| {
                let area = frame.area();
                let rows = (0..area.height).map(|_| Line::from("INSPECT"));
                frame.render_widget(Paragraph::new(rows.collect::<Vec<_>>()), area);
            })
            .unwrap();
        self.pump();
    }

    fn inspect(&mut self, active: bool) {
        self.terminal.set_inspection(active).unwrap();
        self.pump();
    }

    fn history(&mut self, lines: &[&str]) {
        let lines = lines
            .iter()
            .map(|line| Line::from(line.to_string()))
            .collect();
        self.terminal.insert_history(lines).unwrap();
        self.pump();
    }

    /// The visible rows, top to bottom, without trailing blanks.
    fn rows(&self) -> Vec<String> {
        self.parser
            .screen()
            .rows(0, WIDTH)
            .map(|row| row.trim_end().to_string())
            .collect()
    }

    /// Every row of the scrollback, oldest first.
    fn scrollback(&mut self) -> Vec<String> {
        let screen = self.parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let kept = screen.scrollback();
        let mut all = Vec::new();
        for offset in (1..=kept).rev() {
            screen.set_scrollback(offset);
            all.extend(
                screen
                    .rows(0, WIDTH)
                    .next()
                    .map(|row| row.trim_end().to_string()),
            );
        }
        screen.set_scrollback(0);
        all
    }

    /// Every row of the scrollback, oldest first, then the visible rows.
    fn everything(&mut self) -> Vec<String> {
        let mut all = self.scrollback();
        all.extend(self.rows());
        all
    }

    /// The first visible row of the live area drawn by `draw_main`.
    fn live_top(&self) -> Option<usize> {
        self.rows()
            .iter()
            .position(|row| row.starts_with("live ") || row == "FOOTER")
    }

    /// What the terminal shows as history: the scrollback, then the visible rows above the live
    /// area. Fails when the live area is missing or a live row is left anywhere else.
    fn history_rows(&mut self, live: u16) -> Result<Vec<String>, String> {
        let rows = self.rows();
        let top = self.live_top().ok_or(format!("no live area: {rows:#?}"))?;
        let bottom = top + usize::from(live);
        if bottom > rows.len() || rows[bottom..].iter().any(|row| !row.is_empty()) {
            return Err(format!("rows under the live area: {rows:#?}"));
        }
        let mut history = self.scrollback();
        history.extend(rows[..top].iter().cloned());
        match history
            .iter()
            .any(|row| row.starts_with("live ") || row == "FOOTER" || row.contains("INSPECT"))
        {
            true => Err(format!("a live row in the history: {history:#?}")),
            false => Ok(history),
        }
    }

    /// The terminal reads exactly `expected` as history, with one live area of `live` rows and
    /// no old footer or inspector frame left behind.
    fn assert_history(&mut self, live: u16, expected: &[String]) {
        assert_eq!(self.history_rows(live).as_deref(), Ok(expected));
        let all = self.everything();
        assert_eq!(
            all.iter().filter(|row| *row == "FOOTER").count(),
            1,
            "an old footer frame is left behind: {all:#?}"
        );
    }
}

fn numbered(prefix: &str, range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| format!("{prefix} {n:02}")).collect()
}

/// Twelve lines of history and two fresh ones, then a Subagent's view, then main's frame again at
/// `back` rows instead of `live`.
fn returns_from_a_subagents_view(live: u16, back: u16) {
    let mut screen = Replay::new(live);
    screen.draw_main(live);
    screen.history(&["fresh 00", "fresh 01"]);
    screen.draw_main(live);

    screen.inspect(true);
    screen.draw_inspector();
    screen.inspect(false);
    screen.draw_main(back);

    let mut expected = numbered("history", 0..12);
    expected.extend(numbered("fresh", 0..2));
    screen.assert_history(back, &expected);
}

#[test]
fn main_returns_without_a_gap_after_a_subagents_view_while_its_height_grew() {
    returns_from_a_subagents_view(4, 7);
}

#[test]
fn main_returns_without_a_gap_after_a_subagents_view_while_its_height_shrank() {
    returns_from_a_subagents_view(7, 4);
}

#[test]
fn main_returns_without_a_gap_when_its_height_did_not_change() {
    returns_from_a_subagents_view(5, 5);
}

#[test]
fn a_shrinking_live_area_keeps_its_top_row_and_leaves_the_rows_it_frees_empty() {
    let mut screen = Replay::new(7);
    screen.draw_main(7);

    screen.draw_main(4);

    let rows = screen.rows();
    assert_eq!(rows[..3], ["history 09", "history 10", "history 11"]);
    assert_eq!(
        &rows[3..7],
        ["live 0", "live 1", "live 2", "FOOTER"],
        "{rows:#?}"
    );
    assert!(rows[7..].iter().all(String::is_empty), "{rows:#?}");
}

#[test]
fn main_returns_to_where_it_was_after_a_subagents_view_when_the_screen_was_not_full() {
    for (live, back) in [(4, 4), (4, 7), (7, 4), (4, 9)] {
        let mut screen = Replay::after(2, live);
        screen.draw_main(live);
        screen.history(&["fresh a"]);
        screen.draw_main(live);

        screen.inspect(true);
        screen.draw_inspector();
        screen.inspect(false);
        screen.draw_main(back);

        let everything = screen.everything();
        assert_eq!(
            everything
                .iter()
                .filter(|row| row.contains("FOOTER"))
                .count(),
            1,
            "{live} -> {back}: {everything:#?}"
        );
        let rows = screen.rows();
        let footer = rows.iter().position(|row| row == "FOOTER");
        assert!(footer.is_some(), "{live} -> {back}: {rows:#?}");
        // Nothing is lost: what the live area pushed up is in the scrollback.
        for kept in ["history 00", "history 01", "fresh a"] {
            assert!(
                everything.iter().any(|row| row == kept),
                "{live} -> {back}: {everything:#?}"
            );
        }
    }
}

#[test]
fn a_shrink_at_the_bottom_keeps_the_top_row() {
    assert_eq!(
        next_viewport_area(Rect::new(0, 10, 80, 14), (80, 24), 8),
        Rect::new(0, 10, 80, 8)
    );
}

#[test]
fn growth_moves_the_top_row_up_only_when_the_area_would_leave_the_screen() {
    assert_eq!(
        next_viewport_area(Rect::new(0, 10, 80, 8), (80, 24), 12),
        Rect::new(0, 10, 80, 12)
    );
    assert_eq!(
        next_viewport_area(Rect::new(0, 10, 80, 8), (80, 24), 20),
        Rect::new(0, 4, 80, 20)
    );
}

#[test]
fn a_shrink_above_the_bottom_keeps_the_top_row() {
    assert_eq!(
        next_viewport_area(Rect::new(0, 4, 80, 10), (80, 24), 6),
        Rect::new(0, 4, 80, 6)
    );
}

#[test]
fn history_inserted_after_a_shrink_at_the_bottom_leaves_no_gap() {
    let mut screen = Replay::new(7);
    screen.draw_main(7);
    screen.draw_main(4);
    screen.history(&["fresh 00", "fresh 01"]);
    screen.draw_main(4);

    let mut expected = numbered("history", 0..12);
    expected.extend(numbered("fresh", 0..2));
    assert_eq!(screen.history_rows(4), Ok(expected));
}

/// One step of a session at the terminal, as the run loop makes them.
#[derive(Debug, Clone, Copy)]
enum Op {
    /// Main's frame at this many rows.
    Draw(u16),
    /// This many fresh history lines.
    History(u16),
    /// A Subagent's view, then main's frame at this many rows.
    Inspect(u16),
}

/// A small deterministic generator, so a failing seed replays.
struct Xorshift(u64);

impl Xorshift {
    fn below(&mut self, bound: u16) -> u16 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % u64::from(bound)) as u16
    }

    /// Mostly small heights, often the whole screen so a shrink follows it.
    fn height(&mut self) -> u16 {
        match self.below(4) {
            0 => HEIGHT,
            _ => 1 + self.below(HEIGHT),
        }
    }

    fn op(&mut self) -> Op {
        match self.below(6) {
            0..=2 => Op::Draw(self.height()),
            3 | 4 => Op::History(1 + self.below(3)),
            _ => Op::Inspect(self.height()),
        }
    }
}

/// Runs `ops` from `lines` of history and `live` reserved rows. Checks after every step that the
/// terminal reads exactly the history inserted so far, in order, and returns what it did not.
fn replay(lines: u16, live: u16, ops: &[Op]) -> Result<(), String> {
    let mut screen = Replay::after(lines, live);
    let mut expected = numbered("history", 0..usize::from(lines));
    let mut height = live;
    screen.draw_main(height);
    let mut fresh = 0;
    for (step, op) in ops.iter().enumerate() {
        match *op {
            Op::Draw(rows) => height = rows,
            // A live area as tall as the screen has no room to insert above.
            Op::History(count) if height < HEIGHT => {
                let new = numbered("fresh", fresh..fresh + usize::from(count));
                fresh += usize::from(count);
                let refs: Vec<&str> = new.iter().map(String::as_str).collect();
                screen.history(&refs);
                expected.extend(new);
            }
            Op::History(_) => {}
            Op::Inspect(rows) => {
                screen.inspect(true);
                screen.draw_inspector();
                screen.inspect(false);
                height = rows;
            }
        }
        screen.draw_main(height);
        let history = screen
            .history_rows(height)
            .map_err(|why| format!("step {step} {op:?}: {why}"))?;
        if history != expected {
            return Err(format!(
                "step {step} {op:?}: expected {expected:#?}, got {history:#?}"
            ));
        }
    }
    Ok(())
}

/// Drops every step that the failure does not need.
fn shortest_failure(lines: u16, live: u16, mut ops: Vec<Op>, mut why: String) -> (Vec<Op>, String) {
    let mut at = 0;
    while at < ops.len() {
        let mut fewer = ops.clone();
        fewer.remove(at);
        match replay(lines, live, &fewer) {
            Err(still) => {
                ops = fewer;
                why = still;
            }
            Ok(()) => at += 1,
        }
    }
    (ops, why)
}

#[test]
fn random_sequences_leave_exactly_the_inserted_history_in_scrollback() {
    for seed in 1..=300u64 {
        let mut random = Xorshift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let lines = random.below(13);
        let live = 2 + random.below(6);
        let ops: Vec<Op> = (0..30).map(|_| random.op()).collect();
        if let Err(why) = replay(lines, live, &ops) {
            let (ops, why) = shortest_failure(lines, live, ops, why);
            panic!("seed {seed}, {lines} lines, {live} live rows, {ops:?}: {why}");
        }
    }
}

/// The shortest failure the random sequences found: with one row above the live area, a scroll
/// region of that one row is ignored by a terminal, which scrolled the whole screen instead.
#[test]
fn history_inserted_with_one_row_above_the_live_area_does_not_scroll_the_live_area_away() {
    let ops = [
        Op::Draw(9),
        Op::History(2),
        Op::History(3),
        Op::History(2),
        Op::History(2),
    ];

    assert_eq!(replay(11, 2, &ops), Ok(()));
}

/// The frame clock holds crossterm's reader while frames are drawn, so asking where the cursor
/// is would wait for it.
#[test]
fn a_viewport_that_grows_shrinks_and_moves_redraws_without_asking_for_the_cursor() {
    const NO_CURSOR: Screen = Screen {
        size: fixed_size,
        cursor: || Err(io::Error::other("the cursor was asked for")),
    };
    let numbered = |count: u16| -> Vec<String> {
        (0..count)
            .map(|line| format!("history {line:02}"))
            .collect()
    };
    let mut replay = Replay::new(3);
    replay.terminal = RealmTerminal::over(open_pipe, NO_CURSOR, Rect::new(0, 7, WIDTH, 3)).unwrap();
    replay.draw_main(3);

    replay.draw_main(6);
    assert_eq!(replay.live_top(), Some(4), "grown, so moved up");
    replay.assert_history(6, &numbered(12));

    replay.draw_main(2);
    assert_eq!(replay.live_top(), Some(4));
    replay.assert_history(2, &numbered(12));

    replay.history(&["pushed"]);
    replay.draw_main(2);
    assert_eq!(replay.live_top(), Some(5), "history moved it down");
    let mut expected = numbered(12);
    expected.push("pushed".to_string());
    replay.assert_history(2, &expected);
}
