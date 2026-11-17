use super::cursor::move_cursor_by_word;
use super::*;

use tuirealm::component::AppComponent;
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::Attribute;
use tuirealm::state::StateValue;

use std::cell::Cell;
use std::rc::Rc;

/// A composer that reads its picker route from the returned cell, as it reads the Model's.
fn composer_with_route() -> (Composer, Rc<Cell<PickerRoute>>) {
    let route = Rc::new(Cell::new(PickerRoute::Closed));
    let reader = route.clone();
    (
        Composer::new().with_picker_route(move || reader.get()),
        route,
    )
}

fn key(code: Key) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    })
}

fn ctrl_key(code: Key) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::CONTROL,
    })
}

fn alt_key(code: Key) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::ALT,
    })
}

fn key_with_modifiers(code: Key, modifiers: KeyModifiers) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent { code, modifiers })
}

fn key_event(code: Key, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent { code, modifiers }
}

fn composer_lines(composer: &Composer) -> Vec<String> {
    composer
        .state()
        .unwrap_vec()
        .into_iter()
        .map(StateValue::unwrap_string)
        .collect()
}

fn composer_text(composer: &Composer) -> String {
    composer_lines(composer).join("\n")
}

fn render_composer_buffer(
    composer: &mut Composer,
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
    terminal
        .draw(|frame| composer.view(frame, Rect::new(0, 0, width, height)))
        .expect("composer render should succeed");
    terminal.backend().buffer().clone()
}

fn buffer_row_string(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
    let area = buffer.area();
    let width = usize::from(area.width);
    let start = usize::from(row) * width;
    buffer.content()[start..start + width]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
}

fn buffer_cell_bg(
    buffer: &ratatui::buffer::Buffer,
    column: u16,
    row: u16,
) -> ratatui::style::Color {
    let area = buffer.area();
    let width = usize::from(area.width);
    buffer.content()[usize::from(row) * width + usize::from(column)].bg
}

mod history_intents;
mod input_limit;
mod key_mapping;
mod line_editing;
mod pickers;
mod rendering;
mod slash_edit;
mod submission;
