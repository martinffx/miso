//! What the mouse does in the Transcript: the wheel, the follow control, and the Mouse Selection
//! from its press to the end of its copy. What is selected, with the mouse or in select mode, is
//! read from the Session as it was when it began, which the view shows meanwhile; the UI Store
//! holds only which of the two there is.
//!
//! Click counts, edge scrolling and copy on release are derived from OpenAI Codex,
//! `codex-rs/tui/src/transcript_view/input.rs` and `selection.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`).

use super::Transcript;
use crate::agent::types::Session;
use crate::ui::store::ui::{
    CopyId, TranscriptMode, UiAction, inspected, last_copy, transcript_mode,
};
use crate::ui::views::footer::CopyOutcome;
use crate::ui::views::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::ui::views::transcript::position::Position;
use crate::ui::views::transcript::select_mode::SelectMode;
use crate::ui::views::transcript::selection::{Selection, SelectionUnit};
use crate::ui::views::transcript::snapshot::TranscriptSnapshot;
use ratatui::layout::Rect;
use std::time::{Duration, Instant};
use tuirealm::event::{MouseButton, MouseEvent, MouseEventKind};
use uuid::Uuid;

/// Rows one wheel event moves.
const WHEEL_ROWS: isize = 3;
/// The longest between two presses on one cell for the second to count as a repeat.
const CLICK_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Clone, Copy)]
pub(super) struct Click {
    at: Instant,
    cell: (u16, u16),
    /// One, two or three presses in a row.
    count: u8,
}

pub(super) struct ActiveSelection {
    pub(super) selection: Selection,
    /// What the selection reads, which the view draws while it lasts.
    pub(super) pinned: TranscriptProps,
    pub(super) viewed: Option<Uuid>,
    pub(super) gesture: Gesture,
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
    /// Released: the selection stays until this copy ends.
    Copying(CopyId),
    /// The copy failed, so the selection stays for another try.
    CopyFailed,
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pressed_row: u16,
    /// Edge scrolling waits for this, so that a drag along an edge row moves nothing.
    left_row: bool,
    /// The screen cell, as `(row, column)`, that edge scrolling extends to; `None` once the wheel
    /// has moved the text under it.
    pointer: Option<(u16, u16)>,
}

impl ActiveSelection {
    /// Whether it is still of what is shown: the same agent's same Session, and not cleared.
    pub(super) fn outlives(
        &self,
        viewed: Option<Uuid>,
        live: &Session,
        mode: Option<TranscriptMode>,
    ) -> bool {
        self.viewed == viewed && self.pinned.session.id() == live.id() && self.is_in(mode)
    }

    /// Whether the UI Store is still in the mode this belongs to.
    fn is_in(&self, mode: Option<TranscriptMode>) -> bool {
        match self.gesture {
            Gesture::Pressed { .. } => true,
            Gesture::Cursor(_) => mode == Some(TranscriptMode::Select),
            Gesture::Dragging(_) | Gesture::Copying(_) | Gesture::CopyFailed => {
                mode == Some(TranscriptMode::Selection)
            }
        }
    }

    /// Whether select mode made it, which covering the view does not end.
    pub(super) fn has_cursor(&self) -> bool {
        matches!(self.gesture, Gesture::Cursor(_))
    }

    /// Wraps what is pinned for `width`, and returns it to be drawn.
    pub(super) fn resize(&mut self, width: u16) -> TranscriptProps {
        self.pinned.width = width;
        self.selection.resize(width);
        self.pinned.clone()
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
    /// press, drag and release over the transcript selects and copies.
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
                self.clear_selection();
                self.read_from(Position::Latest);
            }
            MouseEventKind::Down(MouseButton::Left) if on_text => self.press(cell),
            MouseEventKind::Drag(MouseButton::Left) => self.drag(cell),
            MouseEventKind::Up(MouseButton::Left) => self.release(cell),
            _ => {}
        }
    }

    /// The wheel moves the text under a still pointer, which then scrolls no more until it is
    /// dragged again.
    fn wheel(&mut self, rows: isize) {
        if let Some(ActiveSelection {
            gesture: Gesture::Dragging(drag),
            ..
        }) = &mut self.selecting
        {
            drag.pointer = None;
        }
        self.scroll(rows);
    }

    fn press(&mut self, (row, column): (u16, u16)) {
        // A release that never came leaves a selection, which this press replaces.
        self.clear_selection();
        let unit = match self.count_click((row, column)) {
            1 => SelectionUnit::Character,
            2 => SelectionUnit::Word,
            _ => SelectionUnit::Line,
        };
        let position = self.position();
        let Some(drawn) = self.drawn_view().cloned() else {
            return;
        };
        let cache = match drawn.viewed {
            None => &mut self.root.cache,
            Some(_) => &mut self.child.cache,
        };
        let snapshot = TranscriptSnapshot::take(drawn.props.clone());
        let cell = in_view(drawn.pointer, (row, column));
        let Some(selection) = Selection::start(cache, snapshot, position, drawn.height, cell, unit)
        else {
            return;
        };
        let taken = !selection.is_empty();
        self.selecting = Some(ActiveSelection {
            selection,
            pinned: drawn.props.clone(),
            viewed: drawn.viewed,
            gesture: Gesture::Pressed { row },
        });
        // A word or a line is selected by the press itself.
        if taken {
            self.select(Drag {
                pressed_row: row,
                left_row: false,
                pointer: Some((row, column)),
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
        let drag = match self.selecting.as_ref().map(|selecting| selecting.gesture) {
            Some(Gesture::Pressed { row: pressed_row }) => Drag {
                pressed_row,
                left_row: false,
                pointer: None,
            },
            Some(Gesture::Dragging(drag)) => drag,
            Some(Gesture::Cursor(_) | Gesture::Copying(_) | Gesture::CopyFailed) | None => return,
        };
        self.extend((row, column));
        let drag = Drag {
            left_row: drag.left_row || row != drag.pressed_row,
            pointer: Some((row, column)),
            ..drag
        };
        match &mut self.selecting {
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
        let cache = match viewed {
            None => &mut self.root.cache,
            Some(_) => &mut self.child.cache,
        };
        if let Some(selecting) = &mut self.selecting {
            let cell = in_view(drawn.pointer, cell);
            selecting
                .selection
                .extend(cache, position, drawn.height, cell);
        }
    }

    /// Something is selected and the button is down. The first time, the UI Store is told, and
    /// the view is held.
    fn select(&mut self, drag: Drag) {
        let Some(selecting) = &mut self.selecting else {
            return;
        };
        let first = matches!(selecting.gesture, Gesture::Pressed { .. });
        selecting.gesture = Gesture::Dragging(drag);
        if first {
            self.ui.borrow_mut().dispatch(UiAction::SelectionStarted);
            self.hold_view();
        }
    }

    /// Holds a view that follows where it is, for as long as what it shows is selected from.
    pub(super) fn hold_view(&mut self) {
        if self.position() != Position::Latest {
            return;
        }
        let Some(since) = self.selecting.as_ref().map(|s| s.pinned.session.clone()) else {
            return;
        };
        let Some((viewed, height)) = self.drawn_view().map(|drawn| (drawn.viewed, drawn.height))
        else {
            return;
        };
        let pane = match viewed {
            None => &mut self.root,
            Some(_) => &mut self.child,
        };
        let Some(layout) = pane.cache.laid_out() else {
            return;
        };
        let held = layout.hold(Position::Latest, height, 0);
        pane.held_since = Some(since);
        self.read_from(held);
    }

    fn release(&mut self, (row, column): (u16, u16)) {
        let drag = match self.selecting.as_ref().map(|selecting| selecting.gesture) {
            // A click.
            Some(Gesture::Pressed { .. }) => {
                self.selecting = None;
                return;
            }
            Some(Gesture::Dragging(drag)) => drag,
            Some(Gesture::Cursor(_) | Gesture::Copying(_) | Gesture::CopyFailed) | None => return,
        };
        // After the wheel, the cell under the pointer is not where the drag ended.
        if drag.pointer.is_some() {
            self.extend((row, column));
        }
        self.copy_selection();
    }

    /// Copies what is selected, and keeps it until the copy ends; with nothing to copy it goes
    /// at once.
    pub(super) fn copy_selection(&mut self) {
        let viewed = self.ui.borrow().select(inspected);
        let cache = match viewed {
            None => &mut self.root.cache,
            Some(_) => &mut self.child.cache,
        };
        let Some(selecting) = &mut self.selecting else {
            return;
        };
        let copy = selecting.selection.text(cache).and_then(|text| {
            let mut clipboard = self.clipboard.borrow_mut();
            clipboard.as_mut().map(|clipboard| clipboard.copy(text))
        });
        match copy {
            Some(id) => selecting.gesture = Gesture::Copying(id),
            None => self.clear_selection(),
        }
    }

    /// Starts select mode when the Composer has asked for it, and lets go of a selection that
    /// something else cleared, or whose copy has ended.
    pub(super) fn settle_selection(&mut self) {
        let mode = self.ui.borrow().select(transcript_mode);
        if mode == Some(TranscriptMode::Select)
            && !self
                .selecting
                .as_ref()
                .is_some_and(ActiveSelection::has_cursor)
        {
            self.start_select_mode();
            return;
        }
        let Some(selecting) = &mut self.selecting else {
            return;
        };
        if !selecting.is_in(mode) {
            self.selecting = None;
            return;
        }
        let Gesture::Copying(id) = selecting.gesture else {
            return;
        };
        let failed = self.ui.borrow().select(|ui| {
            last_copy(ui)
                .filter(|result| result.id == id)
                .map(|result| matches!(result.outcome, CopyOutcome::Failed(_)))
        });
        match failed {
            Some(true) => selecting.gesture = Gesture::CopyFailed,
            Some(false) => self.clear_selection(),
            None => {}
        }
    }

    /// A key or a paste ends a press that has selected nothing, which the UI Store, and so the
    /// Composer, does not know of. Its release may never come.
    pub(super) fn abandon_press(&mut self) {
        if let Some(ActiveSelection {
            gesture: Gesture::Pressed { .. },
            ..
        }) = self.selecting
        {
            self.selecting = None;
        }
    }

    /// Drops any selection and leaves select mode.
    pub(super) fn clear_selection(&mut self) {
        self.selecting = None;
        if self.ui.borrow().select(transcript_mode).is_some() {
            self.ui.borrow_mut().dispatch(UiAction::ClearSelection);
        }
    }

    /// Tells the UI Store of a selection a draw let go of, and scrolls a row toward the edge a
    /// still pointer is on.
    pub(super) fn tick_selection(&mut self) {
        let drag = match &self.selecting {
            None => {
                self.clear_selection();
                return;
            }
            Some(ActiveSelection {
                gesture: Gesture::Dragging(drag),
                ..
            }) => *drag,
            Some(_) => return,
        };
        let Some(pointer) = drag.pointer.filter(|_| drag.left_row) else {
            return;
        };
        let Some(drawn) = self.drawn_view() else {
            return;
        };
        let (area, height) = (drawn.pointer, drawn.height);
        let row = in_view(area, pointer).0;
        let rows = if row == 0 {
            -1
        } else if row >= height.saturating_sub(1) {
            1
        } else {
            return;
        };
        let cache = match drawn.viewed {
            None => &self.root.cache,
            Some(_) => &self.child.cache,
        };
        let from = self.position();
        let Some(to) = cache
            .laid_out()
            .map(|layout| layout.hold(from, height, rows))
        else {
            return;
        };
        if to != from {
            self.read_from(to);
            self.extend(pointer);
        }
    }
}
