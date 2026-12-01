use super::*;
use crate::ui::views::text::SafeText;

/// One row of a mounted-style component, as drawn at 80 columns.
pub(super) fn row_of(component: &mut impl tuirealm::component::Component) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 1)).unwrap();
    terminal
        .draw(|frame| component.view(frame, frame.area()))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..80)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// A Mode Line over the Model's stores.
pub(super) fn mode_line_of<T: MisoTerminal>(model: &Model<T>) -> ModeLine {
    ModeLine::new(
        model.agent.clone(),
        model.ui.clone(),
        model.composer_store.clone(),
        model.selection_metadata.current_mode.clone(),
        model.clock.clone(),
    )
}

pub(super) fn status_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut status_bar_of(model))
}

/// The Activity Row as drawn: the Model's facts through the Component.
pub(super) fn activity_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut ActivityRow::new(
        model.agent.clone(),
        model.ui.clone(),
        model.session_turn.clone(),
    ))
}

pub(super) fn type_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
    for ch in text.chars() {
        send_key(model, tuirealm::event::Key::Char(ch));
    }
}

pub(super) fn paste_text<T: MisoTerminal>(model: &mut Model<T>, text: &str) {
    let event = tuirealm::event::Event::Paste(text.to_string());
    let msg = model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&event);
    model.forward_to_subscribers(&event);
    model.process_realm_messages(msg.into_iter().collect());
}

/// Opens the Command Picker as a built-in does, then lets the Picker see the request on the
/// next event, as the frame Tick does.
pub(super) fn open_command_picker<T: MisoTerminal>(model: &mut Model<T>) {
    model.update(UiMsg::OpenPicker(PickerKind::Commands));
    model.forward_to_subscribers(&tuirealm::event::Event::Tick);
}

pub(super) fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

pub(super) fn normalize_rendered_text(text: &str) -> String {
    text.split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn buffer_row_string(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
    let area = buffer.area();
    let width = usize::from(area.width);
    let start = usize::from(row) * width;
    buffer.content()[start..start + width]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
}

/// Renders one frame of a `Model<FakeTerminal>` and returns it as plain
/// text, one row per line — the same view `UiHarness::frame` gives, for the
/// tests in this file that build a bare `Model` instead of a full harness.
pub(super) fn frame_text(model: &mut Model<FakeTerminal>) -> String {
    model.draw();
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (0..buffer.area.height)
        .map(|row| buffer_row_string(buffer, row))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Renders one frame and returns the picker's status-area rows as plain
/// text, one row per line — the same area `render_picker_inline` draws to,
/// and no more (the composer gutter and transcript print similar text
/// elsewhere in the frame, so a whole-frame check would be ambiguous).
/// Reuses `Model::measure_layout`/`Layout::areas`, the same layout math
/// `Model::view` itself uses, instead of reimplementing it. A picker's kind
/// is identified from its rows' content (`picker_title` is test-only and
/// never rendered): `/help` for Commands, `? for help menu` for Help, file
/// rows or `scanning files` for Files, a model-name row for Models, a theme
/// name like `catppuccin` for Themes, a mode row for Modes, `Enter inspect`
/// for Agents. The selected row is prefixed with
/// `crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL`.
pub(super) fn rendered_picker(model: &mut Model<FakeTerminal>) -> Vec<String> {
    model.draw();
    // `terminal.size()` is the full terminal size `Model::view` itself feeds
    // into `measure_layout` (here always the fixed `screen_height` a
    // `FakeTerminal` is built with). The drawn buffer's own area is smaller
    // — it's sized to the *computed* `viewport_height` — so using it as the
    // height input here would feed a shrunk height back into the same
    // metrics call and compute the wrong areas.
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.measure_layout(width, height, model.stream.borrow().live_line_count());
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        width,
        metrics.viewport_height,
    ));
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.status.y..areas.status.y + areas.status.height)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

pub(super) fn shows(body: &[String], text: &str) -> bool {
    body.iter().any(|row| row.contains(text))
}

/// The rows the agent blocks would draw in a `width` x `height` area.
pub(super) fn agent_viewport_lines<T: MisoTerminal>(
    model: &mut Model<T>,
    width: u16,
    height: u16,
) -> Vec<ratatui::text::Line<'static>> {
    sync_agent_blocks(model, width);
    model.agent_blocks.borrow().lines(height)
}

/// Whether the frame shows the composer's cursor: the cell drawn with the accent, reversed.
pub(super) fn cursor_shown(model: &mut Model<FakeTerminal>) -> bool {
    model.draw();
    let want = crate::ui::theme::default_theme().accent_bold.reversed();
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    buffer.content().iter().any(|cell| {
        cell.fg == want.fg.unwrap() && cell.modifier.contains(ratatui::style::Modifier::REVERSED)
    })
}

/// The fake terminal's draw count since the harness was built.
pub(super) fn draws(harness: &UiHarness) -> usize {
    harness.model.terminal.as_ref().unwrap().draws
}

/// The text of the live tail the Stream Section would show at the current layout.
pub(super) fn live_text<T: MisoTerminal>(model: &Model<T>) -> String {
    let remaining = model.stream.borrow().live_line_count();
    let height = model.terminal.as_ref().map_or(u16::MAX, |terminal| {
        let (width, height) = terminal.size().unwrap_or((80, 24));
        model.measure_layout(width, height, remaining).stream_height
    });
    let tail = crate::ui::views::projection::visible_tail(
        model.stream.borrow().rendered(),
        model.stream.borrow().committed_line_cursor(),
        height,
    );
    let text = tail
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    SafeText::from_raw(&text).as_str().to_string()
}

pub(super) fn inserted_text(model: &Model<FakeTerminal>) -> String {
    model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(|line| line.to_string().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn mode_line_text<T: MisoTerminal>(model: &Model<T>) -> String {
    row_of(&mut mode_line_of(model))
}
