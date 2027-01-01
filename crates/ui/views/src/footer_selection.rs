//! Mouse selection over the displayed rows below the Transcript. Drawn last, so the clipboard
//! gets exactly the displayed cells even if the draft, counters or agent output change mid-drag.

use crate::SharedClipboard;
use crate::types::UiMsg;
use miso_ui_components::footer::CopyOutcome;
use miso_ui_components::transcript::selection::Copied;
use miso_ui_store::screen::{Base, PromptKind, current};
use miso_ui_store::ui::{CopyId, PickerKind, UiAction, footer_selected, last_copy, picker_open};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, MouseButton, MouseEventKind, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::state::State;
use uuid::Uuid;

struct Range {
    anchor: Position,
    end: Position,
}

impl Range {
    /// Endpoints are between cells, as in the Transcript. A wide symbol occupies one clipboard
    /// character even when its trailing cell is just a space in the terminal buffer.
    fn rows(&self, frame: &Buffer, mut visit: impl FnMut(u16, u16, &str)) {
        let (start, stop) = if (self.anchor.y, self.anchor.x) <= (self.end.y, self.end.x) {
            (self.anchor, self.end)
        } else {
            (self.end, self.anchor)
        };
        for y in start.y..=stop.y {
            let from = if y == start.y { start.x } else { frame.area.x };
            let to = if y == stop.y {
                stop.x
            } else {
                frame.area.right()
            };
            let mut x = frame.area.x;
            while x < to {
                let cell = &frame[(x, y)];
                let (symbol, width) = (cell.symbol(), cell.cell_width().max(1));
                let next = x.saturating_add(width);
                if next > from {
                    visit(x, y, symbol);
                }
                x = next;
            }
        }
    }

    fn text(&self, frame: &Buffer) -> String {
        let mut text = String::new();
        let mut row = self.anchor.y.min(self.end.y);
        self.rows(frame, |_, y, symbol| {
            if y != row {
                text.truncate(text.trim_end_matches(' ').len());
                text.extend(std::iter::repeat_n('\n', usize::from(y - row)));
                row = y;
            }
            text.push_str(symbol);
        });
        text.truncate(text.trim_end_matches(' ').len());
        text
    }
}

enum Gesture {
    Pressed(Position),
    Dragging(Range),
    Copying(Range, CopyId),
}

/// A change of screen can replace the rows without changing the size of their band.
#[derive(PartialEq, Eq)]
struct Surface {
    root: Option<Uuid>,
    base: Base,
    prompt: Option<PromptKind>,
    picker: Option<PickerKind>,
}

pub struct FooterSelection {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    clipboard: SharedClipboard,
    drawn: Option<Surface>,
    cells: Buffer,
    mode_line: Rect,
    gesture: Option<Gesture>,
}

impl FooterSelection {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>, clipboard: SharedClipboard) -> Self {
        Self {
            agent,
            ui,
            clipboard,
            drawn: None,
            cells: Buffer::empty(Rect::default()),
            mode_line: Rect::default(),
            gesture: None,
        }
    }

    /// The one row allowed to change while waiting for the result of a copy.
    pub fn set_mode_line(&mut self, area: Rect) {
        self.mode_line = area;
    }

    fn surface(&self) -> Surface {
        let agent = self.agent.borrow();
        self.ui.borrow().select(|ui| {
            let screen = current(&agent, ui);
            Surface {
                root: agent.root().map(|session| session.id()),
                base: screen.base,
                prompt: screen.prompt,
                picker: picker_open(ui),
            }
        })
    }

    fn clear(&mut self) {
        self.gesture = None;
        if self.ui.borrow().select(footer_selected) {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::FooterSelected(false));
        }
    }

    fn settle(&mut self) {
        let active = self.ui.borrow().select(footer_selected);
        if !active {
            self.gesture = None;
            return;
        }
        // A prompt can take the screen between two mouse events before the next draw.
        if self.drawn.as_ref() != Some(&self.surface()) {
            self.clear();
            return;
        }
        let Some(gesture) = &self.gesture else {
            // A draw discarded the previous surface.
            self.clear();
            return;
        };
        if let Gesture::Copying(_, id) = gesture {
            let success = self.ui.borrow().select(|ui| {
                last_copy(ui).is_some_and(|result| {
                    result.id == *id && !matches!(result.outcome, CopyOutcome::Failed(_))
                })
            });
            if success {
                self.clear();
            }
        }
    }

    fn press(&mut self, at: Position) {
        self.clear();
        if self.cells.area.contains(at) && self.drawn.as_ref() == Some(&self.surface()) {
            self.gesture = Some(Gesture::Pressed(self.endpoint(at)));
            self.ui
                .borrow_mut()
                .dispatch(UiAction::FooterSelected(true));
        }
    }

    fn endpoint(&self, at: Position) -> Position {
        let area = self.cells.area;
        // The terminal sends no point past its last column.
        Position::new(
            if at.x >= area.right() - 1 {
                area.right()
            } else {
                at.x.max(area.x)
            },
            at.y.clamp(area.y, area.bottom() - 1),
        )
    }

    fn extend(&mut self, at: Position) {
        let end = self.endpoint(at);
        match &mut self.gesture {
            Some(Gesture::Pressed(anchor)) if *anchor != end => {
                self.gesture = Some(Gesture::Dragging(Range {
                    anchor: *anchor,
                    end,
                }));
            }
            Some(Gesture::Dragging(range)) => range.end = end,
            _ => {}
        }
    }

    fn release(&mut self, at: Position) {
        if matches!(self.gesture, Some(Gesture::Copying(..))) {
            return;
        }
        if matches!(self.gesture, Some(Gesture::Dragging(_))) {
            self.extend(at);
        }
        let Some(Gesture::Dragging(range)) = self.gesture.take() else {
            self.clear();
            return;
        };
        let text = range.text(&self.cells);
        if !text.trim().is_empty()
            && let Some(clipboard) = self.clipboard.borrow_mut().as_mut()
        {
            let copied = Copied {
                text,
                markdown: None,
            };
            self.gesture = Some(Gesture::Copying(range, clipboard.copy(copied)));
            return;
        }
        self.clear();
    }
}

impl Component for FooterSelection {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let surface = self.surface();
        if self.cells.area != area
            || self.drawn.as_ref() != Some(&surface)
            || !self.ui.borrow().select(footer_selected)
        {
            self.gesture = None;
        }
        self.drawn = Some(surface);
        if area.is_empty() {
            self.cells.resize(area);
            return;
        }
        let buffer = frame.buffer_mut();
        let width = usize::from(area.width);
        let stride = usize::from(buffer.area.width);
        let first = buffer.index_of(area.x, area.y);
        let rows = (first..).step_by(stride);
        if self.gesture.is_none() {
            // Retain just the selectable rows of the last draw, reusing their allocation.
            self.cells.resize(area);
            for (row, start) in self.cells.content.chunks_exact_mut(width).zip(rows) {
                row.clone_from_slice(&buffer.content[start..start + width]);
            }
            return;
        }
        // Leave the Mode Line free to show the copy result after release.
        let copying = matches!(self.gesture, Some(Gesture::Copying(..)));
        for ((row, start), y) in self
            .cells
            .content
            .chunks_exact_mut(width)
            .zip(rows)
            .zip(area.rows())
        {
            let displayed = &mut buffer.content[start..start + width];
            if copying && y.intersects(self.mode_line) {
                row.clone_from_slice(displayed);
            } else {
                displayed.clone_from_slice(row);
            }
        }
        let Some(Gesture::Dragging(range) | Gesture::Copying(range, _)) = &self.gesture else {
            return;
        };
        range.rows(&self.cells, |x, y, _| {
            if !copying || !self.mode_line.contains(Position::new(x, y)) {
                buffer[(x, y)].modifier.insert(Modifier::REVERSED);
            }
        });
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for FooterSelection {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        self.settle();
        match ev {
            Event::Mouse(mouse) => {
                let at = Position::new(mouse.column, mouse.row);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => self.press(at),
                    MouseEventKind::Drag(MouseButton::Left) if self.gesture.is_some() => {
                        self.extend(at)
                    }
                    MouseEventKind::Up(MouseButton::Left) if self.gesture.is_some() => {
                        self.release(at)
                    }
                    _ => {}
                }
            }
            Event::WindowResize(..) => self.clear(),
            _ => {}
        }
        None
    }
}

/// Called by the focused View before it acts on Esc. Subscribers receive keys after the
/// focused View, so waiting until the selection sees Esc could interrupt the running turn.
pub(crate) fn dismiss(ui: &Shared<UiStore>, event: &Event<NoUserEvent>) -> bool {
    if !matches!(event, Event::Keyboard(_) | Event::Paste(_))
        || !ui.borrow().select(footer_selected)
    {
        return false;
    }
    ui.borrow_mut().dispatch(UiAction::FooterSelected(false));
    matches!(event, Event::Keyboard(key) if key.code == Key::Esc && key.modifiers.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_copy_the_same_visible_rows_without_terminal_padding() {
        let frame = Buffer::with_lines([
            "  > 你好 ",
            "─────────",
            "  mode   ",
            "         ",
            "  agent D",
        ]);
        let first = Position::new(2, 0);
        let last = Position::new(7, 4);
        for (anchor, end) in [(first, last), (last, first)] {
            let marked = Range { anchor, end };
            assert_eq!(marked.text(&frame), "> 你好\n─────────\n  mode\n\n  agent");
        }
    }

    #[test]
    fn either_half_of_a_wide_glyph_includes_the_whole_character() {
        let frame = Buffer::with_lines(["a世z"]);
        for (start, stop) in [(1, 2), (2, 3), (1, 3)] {
            let marked = Range {
                anchor: Position::new(start, 0),
                end: Position::new(stop, 0),
            };
            assert_eq!(marked.text(&frame), "世");
        }
    }

    #[test]
    fn kana_with_sound_marks_are_copied_without_added_spaces() {
        // `Buffer::with_lines` would size the row without the marks and cut it.
        let mut frame = Buffer::empty(Rect::new(0, 0, 20, 1));
        frame.set_string(0, 0, "> ｶﾞｷﾞﾊﾟ z", ratatui::style::Style::default());
        let marked = Range {
            anchor: Position::new(0, 0),
            end: Position::new(frame.area.right(), 0),
        };
        assert_eq!(marked.text(&frame), "> ｶﾞｷﾞﾊﾟ z");
    }
}
