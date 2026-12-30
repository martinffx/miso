use super::*;

use tuirealm::component::AppComponent;
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::Attribute;
use tuirealm::state::StateValue;

use miso_core::config::ThemeName;
use miso_core::protocol::Action;
use miso_ui_store::agent::is_awaiting;
use miso_ui_store::composer::{CursorPlacement, DraftKind};
use miso_ui_store::ui::{PickerKey, PickerRequest, UiAction, pending, picker_keys, picker_open};

/// The Composer's UI Store takes the keymap `[keybinds]` entries of action ID and keys describe.
fn rebind(composer: &Composer, entries: &[(&str, &str)]) {
    let table: toml::Table = entries
        .iter()
        .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
        .collect();
    let keymap = Keymap::parse(Some(&table)).unwrap_or_else(|e| panic!("{e}"));
    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Keymap(Arc::new(keymap)));
}

/// A Composer with a Modal picker open (the Picker has the keys), which it must leave alone.
fn composer_beside_modal() -> Composer {
    let composer = Composer::detached();
    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::from(
            PickerKind::Models,
        )));
    composer
}

/// A Composer whose Agent takes the Commands it sends, which the test reads from the receiver.
fn sending_composer() -> (Composer, miso_ui_store::test_support::ActionReceiver) {
    let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
    let composer = Composer::over(
        miso_ui_store::test_support::detached_over(&wire),
        ComposerStore::new(Arc::default()),
    );
    (
        composer,
        miso_ui_store::test_support::ActionReceiver::over(wire),
    )
}

/// A `sending_composer` over a live root Session, so Commands go to a real root id.
fn rooted_sending_composer() -> (
    Composer,
    miso_ui_store::test_support::ActionReceiver,
    miso_ui_store::test_support::LiveFixture,
) {
    let fixture = miso_ui_store::test_support::LiveFixture::new();
    let rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();
    let composer = Composer::over(store, ComposerStore::new(Arc::default()));
    (composer, rx, fixture)
}

/// A Composer whose Skills are `review`, with the hint `<path>`, and `focus`, whose hint carries
/// a terminal escape and a line break.
fn skill_composer() -> Composer {
    let root = tempfile::tempdir().unwrap();
    let skills = miso_ui_store::test_support::skill_catalog(
        root.path(),
        &[
            ("review", "argument-hint: \"<path>\"\n"),
            ("focus", "argument-hint: \"<path>\\e[31m\\nfocus\"\n"),
        ],
    );
    Composer::over(
        miso_ui_store::test_support::detached(),
        ComposerStore::new(Arc::new(skills)),
    )
}

/// The draft the Composer Store holds.
fn draft(composer: &Composer) -> String {
    composer.store.borrow().draft().to_string()
}

/// What an outside writer, such as a picker's preview, does to the draft.
fn preview_outside(composer: &Composer, text: &str, placement: CursorPlacement) {
    composer.store.borrow_mut().preview(text, placement);
}

/// Loads `text` as the draft, as a restoration does, and shows it in the editor.
fn load(composer: &mut Composer, text: &str) {
    composer.store.borrow_mut().edit(text, text.chars().count());
    render_composer_buffer(composer, 80, 3);
}

/// Records `text` in Composer History as an accepted submission, leaving the draft empty.
fn remember(composer: &Composer, text: &str) {
    let mut store = composer.store.borrow_mut();
    store.edit(text, text.chars().count());
    assert!(store.settle(None, text, DraftKind::Prompt));
}

/// Every keystroke so far reached the store: it holds the text the editor shows.
fn assert_in_step(composer: &Composer) {
    assert_eq!(draft(composer), composer_text(composer));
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

/// The cursor's char offset in the draft, as the Composer Store holds it.
fn cursor(composer: &Composer) -> usize {
    composer.store.borrow().cursor()
}

/// Whether a frame drawn now shows the input limit error on the Composer's bottom edge.
fn shows_limit_error(composer: &mut Composer) -> bool {
    let buffer = render_composer_buffer(composer, 60, 3);
    buffer_row_string(&buffer, 2).contains(INPUT_LIMIT_ERROR)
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

mod highlight;
mod history_intents;
mod input_limit;
mod key_mapping;
mod line_editing;
mod pickers;
mod rendering;
mod send_queued;
mod shell_draft;
mod slash_edit;
mod submission;
