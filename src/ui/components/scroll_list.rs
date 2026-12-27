//! A scrolling window over wrapped lines, with a per-width cache.

use ratatui::{Frame, layout::Rect, text::Line, widgets::Paragraph};

/// Wrapped lines drawn through a scrolling window, rebuilt only when the width changes or the
/// owner calls [`ScrollList::invalidate`]. The window follows a selected row once after
/// [`ScrollList::follow_selection`], so manual scrolling is not undone on every frame.
#[derive(Default)]
pub struct ScrollList {
    wrapped: Option<Wrapped>,
    scroll: usize,
    follow: bool,
    /// How many rows from the top have been on screen, counting only windows that touched or
    /// overlapped what was already seen, so jumping to the end does not count as reading.
    seen: usize,
    /// Rows the window showed at the last draw, the size of one page of scrolling.
    window: usize,
    /// The width the lines were last fitted to. `seen` and `scroll` are rows of that width.
    fitted_width: Option<u16>,
}

/// What a [`ScrollList`] caches for one width.
struct Wrapped {
    width: u16,
    lines: Vec<Line<'static>>,
    selected_row: usize,
    /// Rows from the top that must be seen, at most the number of lines.
    required_rows: usize,
}

impl ScrollList {
    /// Drops the cached lines so the next [`ScrollList::fit`] rebuilds them.
    pub fn invalidate(&mut self) {
        self.wrapped = None;
    }

    /// Starts from the top, then brings the selected row into view on the next draw.
    pub fn reset(&mut self) {
        self.wrapped = None;
        self.scroll = 0;
        self.follow = true;
        self.seen = 0;
        self.fitted_width = None;
    }

    /// Whether the rows the list was built to require have all been on screen.
    pub fn has_seen_required(&self) -> bool {
        self.wrapped
            .as_ref()
            .is_none_or(|wrapped| self.seen >= wrapped.required_rows)
    }

    /// Starts the reading again from the top if a window of `height` rows would cut off a required
    /// row that is on screen now. Call it between [`ScrollList::fit`] and [`ScrollList::render`].
    pub fn restart_if_cut(&mut self, height: usize) {
        let required = self.wrapped.as_ref().map_or(0, |it| it.required_rows);
        if self.scroll.saturating_add(height)
            < required.min(self.scroll.saturating_add(self.window))
        {
            self.scroll = 0;
            self.seen = 0;
        }
    }

    pub fn follow_selection(&mut self) {
        self.follow = true;
    }

    pub fn scroll_to_start(&mut self) {
        self.scroll = 0;
        self.follow = false;
    }

    pub fn scroll_to_end(&mut self) {
        self.scroll = usize::MAX;
        self.follow = false;
    }

    /// Scrolls by `delta` rows. Reading down never steps past the rows seen so far, so a window
    /// smaller than the step cannot skip rows; only an explicit jump (Home/End) can.
    pub fn scroll_by(&mut self, delta: isize) {
        let next = self.scroll.saturating_add_signed(delta);
        self.scroll = if delta > 0 && self.scroll <= self.seen {
            next.min(self.seen)
        } else {
            next
        };
        self.follow = false;
    }

    /// Scrolls by one window of rows. A step the size of the window cannot skip a row, because
    /// reading down never steps past the rows seen so far.
    pub fn scroll_page(&mut self, down: bool) {
        let page = isize::try_from(self.window.max(1)).unwrap_or(isize::MAX);
        self.scroll_by(if down { page } else { -page });
    }

    /// Builds the lines for `width` if they are not cached, and returns how many there are.
    /// `build` returns the lines, the row to keep in view, and how many rows from the top must
    /// be seen.
    pub fn fit(
        &mut self,
        width: u16,
        build: impl FnOnce(u16) -> (Vec<Line<'static>>, usize, usize),
    ) -> usize {
        if self
            .wrapped
            .as_ref()
            .is_none_or(|wrapped| wrapped.width != width)
        {
            let (lines, selected_row, required_rows) = build(width);
            let required_rows = required_rows.min(lines.len());
            // Rows read at another width say nothing about what this width draws, so reading
            // starts again from the top.
            if self.fitted_width.is_some_and(|fitted| fitted != width) {
                self.seen = 0;
                self.scroll = 0;
                self.follow = true;
            }
            self.fitted_width = Some(width);
            self.wrapped = Some(Wrapped {
                width,
                lines,
                selected_row,
                required_rows,
            });
        }
        self.wrapped
            .as_ref()
            .map_or(0, |wrapped| wrapped.lines.len())
    }

    /// Draws the cached lines in `area`. Call [`ScrollList::fit`] first.
    pub fn render(&mut self, frame: &mut Frame, area: Rect) {
        let Some(Wrapped {
            lines,
            selected_row,
            ..
        }) = &self.wrapped
        else {
            return;
        };
        let height = usize::from(area.height);
        if self.follow && height > 0 {
            if *selected_row < self.scroll {
                self.scroll = *selected_row;
            } else if *selected_row >= self.scroll + height {
                self.scroll = selected_row.saturating_sub(height - 1);
            }
            self.follow = false;
        }
        self.scroll = self.scroll.min(lines.len().saturating_sub(height));
        self.window = height;
        if self.scroll <= self.seen {
            self.seen = self.seen.max((self.scroll + height).min(lines.len()));
        }
        let visible: Vec<Line<'static>> = lines
            .iter()
            .skip(self.scroll)
            .take(height)
            .cloned()
            .collect();
        frame.render_widget(Paragraph::new(visible), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn draw(list: &mut ScrollList, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(10, height)).unwrap();
        terminal
            .draw(|frame| list.render(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..10)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn rows(n: usize) -> (Vec<Line<'static>>, usize, usize) {
        (
            (0..n).map(|i| Line::from(format!("row{i}"))).collect(),
            0,
            n,
        )
    }

    #[test]
    fn required_rows_are_seen_only_after_scrolling_through_them() {
        let mut list = ScrollList::default();
        assert_eq!(list.fit(10, |_| rows(5)), 5);
        assert_eq!(draw(&mut list, 2), ["row0", "row1"]);
        assert!(!list.has_seen_required());
        list.scroll_page(true);
        draw(&mut list, 2);
        list.scroll_page(true);
        assert_eq!(draw(&mut list, 2), ["row3", "row4"]);
        assert!(list.has_seen_required());
    }

    #[test]
    fn cached_lines_are_rebuilt_only_on_width_change_or_invalidate() {
        let mut list = ScrollList::default();
        list.fit(10, |_| rows(3));
        assert_eq!(list.fit(10, |_| rows(9)), 3);
        list.invalidate();
        assert_eq!(list.fit(10, |_| rows(9)), 9);
        assert_eq!(list.fit(20, |_| rows(4)), 4);
    }
}
