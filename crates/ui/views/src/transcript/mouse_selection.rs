//! What the mouse does in the Transcript: the wheel, the follow control, opening detail and the Mouse Selection
//! from its press to the end of its copy. What is selected, with the mouse or in select mode, is
//! read from the Session as it was when it began, which the view shows meanwhile; the UI Store
//! holds only which of the two there is.
//!
//! Click counts, edge scrolling and copy on release are derived from OpenAI Codex,
//! `codex-rs/tui/src/transcript_view/input.rs` and `selection.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: clicks are timed by the injected Clock,
//! the selection is the component's own state, and links, hover and right-click are left out.

use super::unloaded::Gathering;
use super::{Doing, Transcript};
use miso_core::types::Excerpt;
use miso_ui_components::banner;
use miso_ui_components::footer::CopyOutcome;
use miso_ui_components::transcript::cache::TranscriptCache;
use miso_ui_components::transcript::position::Position;
use miso_ui_components::transcript::select_mode::SelectMode;
use miso_ui_components::transcript::selection::{Selection, SelectionUnit};
use miso_ui_store::ui::{
    CopyId, TranscriptMode, UiAction, inspected, last_copy, transcript_mode, verbosity,
};
use ratatui::layout::Rect;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuirealm::event::{MouseButton, MouseEvent, MouseEventKind};
use uuid::Uuid;

/// Rows one wheel event moves.
const WHEEL_ROWS: isize = 3;
/// The longest between two presses on one cell for the second to count as a repeat.
const CLICK_INTERVAL: Duration = Duration::from_millis(400);
/// The least time between two rows of edge scrolling, however often the Tick comes. It is under
/// two Tick intervals (16.67 ms), so a late Tick does not make the next one wait, and over one,
/// so about 60 rows a second move.
const EDGE_SCROLL_INTERVAL: Duration = Duration::from_millis(12);

#[derive(Clone, Copy)]
pub(super) struct Click {
    at: Instant,
    cell: (u16, u16),
    /// One, two or three presses in a row.
    count: u8,
}

pub(super) struct ActiveSelection {
    /// Boxed, as it pins a Session and its theme.
    pub(super) selection: Box<Selection>,
    pub(super) viewed: Option<Uuid>,
    pub(super) gesture: Gesture,
    /// The copy whose turns are being read, while the selection stays for it.
    pub(super) gathering: Option<Box<Gathering>>,
}

/// How far the gesture has come. The UI Store knows of every one but `Pressed`.
#[derive(Clone, Copy)]
pub(super) enum Gesture {
    /// The button went down on this screen row, and nothing is selected yet.
    Pressed { row: u16 },
    /// The button is down.
    Dragging(Drag),
    /// Select mode: the keys move the cursor.
    Cursor(SelectMode),
    /// Released: the selection stays until this copy succeeds, and for another try if it fails.
    Copying(CopyId),
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pressed_row: u16,
    /// Edge scrolling waits for this, so that a drag along an edge row moves nothing.
    left_row: bool,
    /// The screen cell, as `(row, column)`, that edge scrolling extends to; `None` once the wheel
    /// has moved the text under it.
    pointer: Option<(u16, u16)>,
    /// When edge scrolling last moved a row.
    scrolled: Option<Instant>,
}

impl ActiveSelection {
    /// Whether it is still of what is shown: the same agent's same Session, and not cleared.
    pub(super) fn outlives(
        &self,
        viewed: Option<Uuid>,
        live: &Excerpt,
        mode: Option<TranscriptMode>,
    ) -> bool {
        self.viewed == viewed && self.selection.pinned.session.id() == live.id() && self.is_in(mode)
    }

    /// Whether the UI Store is still in the mode this belongs to.
    fn is_in(&self, mode: Option<TranscriptMode>) -> bool {
        match self.gesture {
            Gesture::Pressed { .. } => true,
            Gesture::Cursor(_) => mode == Some(TranscriptMode::Select),
            Gesture::Dragging(_) | Gesture::Copying(_) => mode == Some(TranscriptMode::Selection),
        }
    }

    /// Whether select mode made it, which covering the view does not end.
    pub(super) fn has_cursor(&self) -> bool {
        matches!(self.gesture, Gesture::Cursor(_))
    }

    /// Moves to another width. `false` when it is to be dropped: a mouse selection with an end
    /// in a table. Select mode's stays.
    pub(super) fn resize(&mut self, cache: &mut TranscriptCache, width: u16) -> bool {
        match &mut self.gesture {
            Gesture::Cursor(select) => {
                select.resize(&mut self.selection, cache, width);
                true
            }
            _ => self.selection.resize(cache, width),
        }
    }

    /// The selected cells of the view, and select mode's cursor.
    pub(super) fn highlighted(
        &self,
        cache: &mut TranscriptCache,
        position: Position,
        height: u16,
    ) -> Vec<Rect> {
        let mut cells = self.selection.highlighted(cache, position, height);
        if let Gesture::Cursor(select) = self.gesture {
            cells.extend(select.cursor_cells(&self.selection, cache, position, height));
        }
        cells
    }
}

/// A screen cell as the view's own, with what is above or left of the view at its edge.
fn in_view(area: Rect, (row, column): (u16, u16)) -> (u16, u16) {
    (row.saturating_sub(area.y), column.saturating_sub(area.x))
}

impl Transcript {
    /// The wheel over the view scrolls it, a left press on the follow control follows, and a left
    /// click toggles detail where a drag would select and copy.
    pub(super) fn point(&mut self, mouse: MouseEvent) {
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let at = (mouse.column, mouse.row).into();
        let over = drawn.pointer.contains(at);
        let on_text = over && mouse.row < drawn.pointer.y + drawn.height;
        let on_control = drawn.control.is_some_and(|row| row.contains(at));
        let cell = (mouse.row, mouse.column);
        match mouse.kind {
            MouseEventKind::ScrollUp if over => self.wheel(-WHEEL_ROWS),
            MouseEventKind::ScrollDown if over => self.wheel(WHEEL_ROWS),
            MouseEventKind::Down(MouseButton::Left) if on_control => {
                self.leave_transcript_mode();
                self.read_from(Position::Latest);
            }
            MouseEventKind::Down(MouseButton::Left) if on_text => {
                self.press(cell);
                if !mouse.modifiers.is_empty() {
                    self.last_click = None;
                }
            }
            // A missed release must not let a drag in the footer copy twice.
            MouseEventKind::Down(MouseButton::Left)
                if self
                    .doing
                    .selection()
                    .is_some_and(|active| !active.has_cursor()) =>
            {
                self.leave_transcript_mode();
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag(cell),
            MouseEventKind::Up(MouseButton::Left) => {
                self.release(cell, on_text && mouse.modifiers.is_empty());
            }
            _ => {}
        }
    }

    /// The wheel moves the text under a still pointer, which then scrolls no more until it is
    /// dragged again.
    fn wheel(&mut self, rows: isize) {
        self.last_click = None;
        if let Doing::Selecting(ActiveSelection {
            gesture: Gesture::Dragging(drag),
            ..
        }) = &mut self.doing
        {
            drag.pointer = None;
        }
        self.scroll(rows);
    }

    pub fn press(&mut self, (row, column): (u16, u16)) {
        // A release that never came leaves a selection, which this press replaces, and a press
        // closes find where it stands.
        self.leave_transcript_mode();
        let unit = match self.count_click((row, column)) {
            1 => SelectionUnit::Character,
            2 => SelectionUnit::Word,
            _ => SelectionUnit::Line,
        };
        let Some(drawn) = self.drawn_view().cloned() else {
            return;
        };
        let cache = &mut self.panes.of(drawn.viewed).cache;
        let cell = in_view(drawn.pointer, (row, column));
        let pinned = drawn.props.clone();
        let Some(selection) =
            Selection::start(cache, pinned, drawn.position, drawn.height, cell, unit)
        else {
            return;
        };
        let taken = !selection.is_empty();
        self.doing = Doing::Selecting(ActiveSelection {
            selection: Box::new(selection),
            viewed: drawn.viewed,
            gesture: Gesture::Pressed { row },
            gathering: None,
        });
        // A word or a line is selected by the press itself.
        if taken {
            self.select(Drag {
                pressed_row: row,
                left_row: false,
                pointer: Some((row, column)),
                scrolled: None,
            });
        }
    }

    fn count_click(&mut self, cell: (u16, u16)) -> u8 {
        let at = (self.clock)();
        let count = self
            .last_click
            .filter(|last| {
                last.cell == cell && at.saturating_duration_since(last.at) < CLICK_INTERVAL
            })
            .map_or(1, |last| last.count % 3 + 1);
        self.last_click = Some(Click { at, cell, count });
        count
    }

    fn drag(&mut self, (row, column): (u16, u16)) {
        self.last_click = None;
        let drag = match self.doing.selection().map(|selecting| selecting.gesture) {
            Some(Gesture::Pressed { row: pressed_row }) => Drag {
                pressed_row,
                left_row: false,
                pointer: None,
                scrolled: None,
            },
            Some(Gesture::Dragging(drag)) => drag,
            Some(Gesture::Cursor(_) | Gesture::Copying(_)) | None => return,
        };
        self.extend((row, column));
        let drag = Drag {
            left_row: drag.left_row || row != drag.pressed_row,
            pointer: Some((row, column)),
            ..drag
        };
        match self.doing.selection() {
            Some(ActiveSelection {
                selection,
                gesture: Gesture::Pressed { .. },
                ..
            }) if selection.is_empty() => {}
            _ => self.select(drag),
        }
    }

    /// Drags the far end to a screen cell of the last draw.
    fn extend(&mut self, cell: (u16, u16)) {
        let position = self.position();
        let viewed = self.ui.borrow().select(inspected);
        let Some(drawn) = self.drawn.as_ref().filter(|drawn| drawn.viewed == viewed) else {
            return;
        };
        let cache = &mut self.panes.of(viewed).cache;
        if let Some(selecting) = self.doing.selection_mut() {
            let cell = in_view(drawn.pointer, cell);
            selecting
                .selection
                .extend(cache, position, drawn.height, cell);
        }
    }

    /// Something is selected and the button is down. The first time, the UI Store is told, and
    /// the view is held.
    fn select(&mut self, drag: Drag) {
        let Some(selecting) = self.doing.selection_mut() else {
            return;
        };
        let first = matches!(selecting.gesture, Gesture::Pressed { .. });
        selecting.gesture = Gesture::Dragging(drag);
        if first {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Selection)));
            self.scroll(0);
        }
    }

    fn release(&mut self, (row, column): (u16, u16), plain: bool) {
        let drag = match self.doing.selection().map(|selecting| selecting.gesture) {
            // Only a single press and release on the same cell can open a row.
            Some(Gesture::Pressed { .. }) => {
                self.doing = Doing::Reading;
                if plain
                    && self
                        .last_click
                        .is_some_and(|click| click.count == 1 && click.cell == (row, column))
                {
                    if self.is_on_logo(row, column) {
                        self.logo_clicked = Some((self.clock)());
                    } else {
                        self.toggle_detail(row);
                    }
                }
                return;
            }
            Some(Gesture::Dragging(drag)) => drag,
            Some(Gesture::Cursor(_) | Gesture::Copying(_)) | None => return,
        };
        // After the wheel, the cell under the pointer is not where the drag ended.
        if drag.pointer.is_some() {
            self.extend((row, column));
        }
        self.copy_selection();
    }

    /// Whether the last draw showed the banner's logo at a screen cell. Only main has a banner.
    fn is_on_logo(&mut self, row: u16, column: u16) -> bool {
        let Some(drawn) = self.drawn_view().filter(|drawn| drawn.viewed.is_none()) else {
            return false;
        };
        let (position, height, area) = (drawn.position, drawn.height, drawn.pointer);
        self.panes.root.cache.laid_out().is_some_and(|layout| {
            let (row, column) = in_view(area, (row, column));
            banner::is_on_logo(&layout.banner_rows(position, height), row, column)
        })
    }

    fn toggle_detail(&mut self, row: u16) {
        let Some(drawn) = self.drawn_view().cloned() else {
            return;
        };
        if drawn.props.verbosity != self.ui.borrow().select(verbosity)
            || drawn.viewed.is_none()
                && self.agent.borrow().root().map(Excerpt::id) != Some(drawn.props.session.id())
        {
            return;
        }
        let position = drawn.position;
        let pane = self.panes.of(drawn.viewed);
        let Some(layout) = pane.cache.laid_out() else {
            return;
        };
        let Some(target) = layout.target_at(position, drawn.height, row - drawn.pointer.y) else {
            return;
        };
        let opened = Arc::make_mut(&mut pane.opened[drawn.props.verbosity as usize]);
        if opened.remove(&target) {
            pane.stayed = None;
        } else {
            opened.insert(target);
            let held = layout.hold_for_open(position, drawn.height);
            pane.stayed = Some(held);
            self.move_to(held);
        }
    }

    /// Copies what is selected, and keeps it until the copy ends; with nothing to copy it goes
    /// at once.
    pub(super) fn copy_selection(&mut self) {
        if self.gather_copy() {
            return;
        }
        let viewed = self.ui.borrow().select(inspected);
        let cache = &mut self.panes.of(viewed).cache;
        let Some(selecting) = self.doing.selection_mut() else {
            return;
        };
        let copy = selecting.selection.copied(cache).and_then(|copied| {
            let mut clipboard = self.clipboard.borrow_mut();
            clipboard.as_mut().map(|clipboard| clipboard.copy(copied))
        });
        match copy {
            Some(id) => selecting.gesture = Gesture::Copying(id),
            None => self.leave_transcript_mode(),
        }
    }

    /// Starts select mode or find when the Composer has asked for it, and lets go of a
    /// selection or find that something else cleared, or a selection whose copy has succeeded.
    /// Tells the UI Store of a selection that a draw let go of.
    pub(super) fn settle_mode(&mut self) {
        let mode = self.ui.borrow().select(transcript_mode);
        if mode == Some(TranscriptMode::Select)
            && !self
                .doing
                .selection()
                .is_some_and(ActiveSelection::has_cursor)
        {
            self.start_select_mode();
            return;
        }
        if mode == Some(TranscriptMode::Find) {
            if !matches!(self.doing, Doing::Finding(_)) {
                self.start_find();
            }
            return;
        }
        let Some(selecting) = self.doing.selection() else {
            self.cancel_find_jump();
            self.doing = Doing::Reading;
            if mode == Some(TranscriptMode::Selection) {
                self.leave_transcript_mode();
            }
            return;
        };
        if !selecting.is_in(mode) {
            self.doing = Doing::Reading;
            return;
        }
        let Gesture::Copying(id) = selecting.gesture else {
            return;
        };
        let copied = self.ui.borrow().select(|ui| {
            last_copy(ui).is_some_and(|result| {
                result.id == id && !matches!(result.outcome, CopyOutcome::Failed(_))
            })
        });
        if copied {
            self.leave_transcript_mode();
        }
    }

    /// A key or a paste ends a press that has selected nothing, which the UI Store, and so the
    /// Composer, does not know of. Its release may never come.
    pub(super) fn abandon_press(&mut self) {
        if let Some(Gesture::Pressed { .. }) =
            self.doing.selection().map(|selecting| selecting.gesture)
        {
            self.doing = Doing::Reading;
        }
    }

    /// Drops any selection or find and leaves its mode.
    pub(super) fn leave_transcript_mode(&mut self) {
        self.cancel_find_jump();
        self.doing = Doing::Reading;
        if self.ui.borrow().select(transcript_mode).is_some() {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::TranscriptMode(None));
        }
    }

    /// Scrolls a row toward the edge a still pointer is on, at most one each
    /// `EDGE_SCROLL_INTERVAL`.
    pub(super) fn tick_selection(&mut self) {
        let Some(&ActiveSelection {
            gesture: Gesture::Dragging(drag),
            ..
        }) = self.doing.selection()
        else {
            return;
        };
        let Some(pointer) = drag.pointer.filter(|_| drag.left_row) else {
            return;
        };
        let now = (self.clock)();
        if drag
            .scrolled
            .is_some_and(|at| now.saturating_duration_since(at) < EDGE_SCROLL_INTERVAL)
        {
            return;
        }
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let (viewed, area, height) = (drawn.viewed, drawn.pointer, drawn.height);
        let row = in_view(area, pointer).0;
        let rows = if row == 0 {
            -1
        } else if row >= height.saturating_sub(1) {
            1
        } else {
            return;
        };
        let from = self.position();
        let Some(to) = self
            .panes
            .of(viewed)
            .cache
            .laid_out()
            .map(|layout| layout.hold(from, height, layout.stop_at_gap(from, height, rows)))
        else {
            return;
        };
        if to != from {
            self.read_from(to);
            self.extend(pointer);
            if let Some(selecting) = self.doing.selection_mut() {
                selecting.gesture = Gesture::Dragging(Drag {
                    scrolled: Some(now),
                    ..drag
                });
            }
        }
    }
}
