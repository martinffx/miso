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

    /// Every row of the scrollback, oldest first, then the visible rows.
    fn everything(&mut self) -> Vec<String> {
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
        all.extend(self.rows());
        all
    }

    fn assert_history_touches_the_live_area(&self, live: u16) {
        let rows = self.rows();
        assert!(
            !rows[usize::from(HEIGHT - live) - 1].is_empty(),
            "a gap above the live area: {rows:#?}"
        );
    }

    fn assert_live_area_is_pinned_to_the_bottom(&mut self, live: u16) {
        let rows = self.rows();
        let top = usize::from(HEIGHT - live);
        let expected: Vec<String> = (0..live - 1)
            .map(|row| format!("live {row}"))
            .chain(["FOOTER".to_string()])
            .collect();
        assert_eq!(&rows[top..], expected.as_slice(), "{rows:#?}");
        assert!(
            rows[..top].iter().all(|row| !row.contains("live ")
                && !row.contains("FOOTER")
                && !row.contains("INSPECT")),
            "{rows:#?}"
        );
        let all = self.everything();
        assert_eq!(
            all.iter().filter(|row| row.contains("FOOTER")).count(),
            1,
            "an old footer frame is left behind: {all:#?}"
        );
        assert!(all.iter().all(|row| !row.contains("INSPECT")), "{all:#?}");
    }
}

#[test]
fn main_returns_to_the_bottom_after_a_subagents_view_while_its_height_grew() {
    let mut screen = Replay::new(4);
    screen.draw_main(4);
    screen.history(&["fresh a", "fresh b"]);
    screen.draw_main(4);

    screen.inspect(true);
    screen.draw_inspector();
    screen.inspect(false);
    // A Subagent started while it was viewed: the Agent List grows the root's frame.
    screen.draw_main(7);

    screen.assert_live_area_is_pinned_to_the_bottom(7);
    screen.assert_history_touches_the_live_area(7);
    let all = screen.everything();
    assert!(all.contains(&"fresh b".to_string()), "{all:#?}");
    assert!(all.contains(&"history 11".to_string()), "{all:#?}");
}

#[test]
fn main_returns_to_the_bottom_after_a_subagents_view_while_its_height_shrank() {
    let mut screen = Replay::new(7);
    screen.draw_main(7);
    screen.history(&["fresh a", "fresh b"]);
    screen.draw_main(7);

    screen.inspect(true);
    screen.draw_inspector();
    screen.inspect(false);
    screen.draw_main(4);

    screen.assert_live_area_is_pinned_to_the_bottom(4);
}

#[test]
fn main_returns_to_the_bottom_when_its_height_did_not_change() {
    let mut screen = Replay::new(5);
    screen.draw_main(5);
    screen.history(&["fresh a"]);
    screen.draw_main(5);

    screen.inspect(true);
    screen.draw_inspector();
    screen.inspect(false);
    screen.draw_main(5);

    screen.assert_live_area_is_pinned_to_the_bottom(5);
    screen.assert_history_touches_the_live_area(5);
}

#[test]
fn a_shrinking_live_area_keeps_its_bottom_row_and_clears_the_rows_it_frees() {
    let mut screen = Replay::new(7);
    screen.draw_main(7);

    screen.draw_main(4);

    let rows = screen.rows();
    assert_eq!(
        &rows[6..],
        ["live 0", "live 1", "live 2", "FOOTER"],
        "{rows:#?}"
    );
    assert!(rows[3..6].iter().all(String::is_empty), "{rows:#?}");
    assert_eq!(rows[..3], ["history 09", "history 10", "history 11"]);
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
                everything.contains(&kept.to_string()),
                "{live} -> {back}: {everything:#?}"
            );
        }
    }
}

#[test]
fn a_shrink_at_the_bottom_keeps_the_bottom_row() {
    assert_eq!(
        next_viewport_area(Rect::new(0, 10, 80, 14), (80, 24), 8),
        Rect::new(0, 16, 80, 8)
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
fn the_rows_a_bottom_shrink_frees_are_above_the_new_viewport() {
    let previous = Rect::new(0, 10, 80, 14);
    let next = Rect::new(0, 16, 80, 8);

    assert_eq!(
        stale_rows_above_after_shrink(previous, next),
        Some(Rect::new(0, 10, 80, 6))
    );
    assert_eq!(stale_rows_after_shrink(previous, next), None);
    assert_eq!(stale_rows_above_after_shrink(next, previous), None);
}
