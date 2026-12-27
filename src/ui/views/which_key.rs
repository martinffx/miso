//! The Which-key Component: while a Pending Prefix waits, the keys that can follow it, in the
//! Status Bar's place.

use crate::identity::Same;
use crate::keymap::{Chord, Keymap};
use crate::ui::components::Memo;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{keymap, pending};
use crate::ui::store::{Shared, UiStore};
use crate::ui::views::theme;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;
use unicode_width::UnicodeWidthStr;

/// Most rows the popup takes.
const MAX_ROWS: u16 = 10;
/// Blank columns between the key and its text, and between entry columns.
const KEY_GAP: usize = 2;
const COLUMN_GAP: usize = 3;

/// What the popup shows: the pending chords and the keymap they are looked up in.
#[derive(Debug, Clone)]
pub(crate) struct WhichKeyProps {
    pending: Vec<Chord>,
    keymap: Arc<Keymap>,
}

impl Same for WhichKeyProps {
    fn same(&self, other: &Self) -> bool {
        self.pending == other.pending && Arc::ptr_eq(&self.keymap, &other.keymap)
    }
}

/// Selector: the popup's props from the UI Store. No chords pending means nothing to show.
pub(crate) fn which_key_props(ui: &Shared<UiStore>) -> WhichKeyProps {
    let ui = ui.borrow();
    WhichKeyProps {
        pending: ui
            .select(pending)
            .map(|pending| pending.chords().to_vec())
            .unwrap_or_default(),
        keymap: ui.select(keymap),
    }
}

/// What the rows depend on.
struct RowsKey {
    props: WhichKeyProps,
    width: u16,
}

impl Same for RowsKey {
    fn same(&self, other: &Self) -> bool {
        self.width == other.width && self.props.same(&other.props)
    }
}

/// The popup's rows at `width`: one `key  text` entry per next key, filled down the columns,
/// as many columns as fit and at most [`MAX_ROWS`] rows.
fn rows(key: &RowsKey) -> Vec<Line<'static>> {
    let RowsKey { props, width } = key;
    if props.pending.is_empty() || *width == 0 {
        return Vec::new();
    }
    let entries: Vec<(String, String)> = props
        .keymap
        .continuations(&props.pending)
        .into_iter()
        .map(|(chord, entry)| (chord.to_string(), entry.to_string()))
        .collect();
    // A prefix nothing continues (the keymap changed under it) has no page.
    if entries.is_empty() {
        return Vec::new();
    }
    let key_width = entries.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
    let cells: Vec<String> = entries
        .iter()
        .map(|(k, text)| format!("{k:<key_width$}{}{text}", " ".repeat(KEY_GAP)))
        .collect();
    let width = usize::from(*width);
    let max_rows = usize::from(MAX_ROWS);
    // The fewest columns that hold every entry in at most MAX_ROWS rows and fit the width; when
    // none fits, one column, so no entry is clipped (it may run past MAX_ROWS; the footer slot
    // clamps its height).
    let fewest = cells.len().div_ceil(max_rows).max(1);
    let layout = |columns: usize| {
        let height = cells.len().div_ceil(columns);
        let widths: Vec<usize> = cells
            .chunks(height)
            .map(|column| column.iter().map(|c| c.width()).max().unwrap_or(0))
            .collect();
        (height, widths)
    };
    let (height, widths) = (fewest..=cells.len().max(fewest))
        .map(layout)
        .find(|(_, widths)| widths.iter().sum::<usize>() + COLUMN_GAP * (widths.len() - 1) <= width)
        .unwrap_or_else(|| layout(1));
    (0..height)
        .map(|row| {
            let mut text = String::new();
            for (column, column_width) in widths.iter().enumerate() {
                let Some(cell) = cells.get(column * height + row) else {
                    break;
                };
                if column > 0 {
                    text.push_str(&" ".repeat(COLUMN_GAP));
                }
                text.push_str(cell);
                text.push_str(&" ".repeat(column_width - cell.width()));
            }
            Line::from(text.trim_end().to_string())
        })
        .collect()
}

/// The Which-key popup: selects its props from the UI Store and keeps its rows in a `Memo`, so
/// they are rebuilt only when the pending chords, the keymap or the width change.
pub(crate) struct WhichKey {
    ui: Shared<UiStore>,
    rows: Memo<RowsKey, Arc<Vec<Line<'static>>>>,
}

impl WhichKey {
    pub fn new(ui: Shared<UiStore>) -> Self {
        Self {
            ui,
            rows: Memo::new(),
        }
    }

    /// The rows for the props the store holds now at `width`, built only when they changed; an
    /// unchanged page is the same `Arc`.
    pub(crate) fn current_rows(&mut self, width: u16) -> Arc<Vec<Line<'static>>> {
        let key = RowsKey {
            props: which_key_props(&self.ui),
            width,
        };
        Arc::clone(self.rows.get(key, |key| Arc::new(rows(key))))
    }
}

impl Measure for WhichKey {
    /// No rows with nothing pending, else the rows the page needs, at most [`MAX_ROWS`].
    fn desired_height(&mut self, width: u16) -> u16 {
        u16::try_from(self.current_rows(width).len()).unwrap_or(MAX_ROWS)
    }
}

impl Component for WhichKey {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let style = self.ui.borrow().select(theme).secondary;
        let rows = self.current_rows(area.width);
        frame.render_widget(Paragraph::new(Vec::clone(&rows)).style(style), area);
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

impl AppComponent<UiMsg, NoUserEvent> for WhichKey {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::ui::UiAction;

    fn chord(text: &str) -> Chord {
        text.parse().unwrap()
    }

    fn keymap_of(entries: &[(&str, &str)]) -> Arc<Keymap> {
        let table: toml::Table = entries
            .iter()
            .map(|(id, keys)| ((*id).to_owned(), toml::Value::String((*keys).to_owned())))
            .collect();
        Arc::new(Keymap::parse(Some(&table)).unwrap())
    }

    fn pressed(ui: &Shared<UiStore>, keys: &[&str]) {
        for key in keys {
            ui.borrow_mut().dispatch(UiAction::KeyPending(chord(key)));
        }
    }

    fn drawn(which_key: &mut WhichKey, width: u16, height: u16) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| which_key.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn the_default_leader_page_is_laid_out_in_columns() {
        let ui = Shared::new(UiStore::default());
        let mut which_key = WhichKey::new(ui.clone());
        pressed(&ui, &["ctrl+x"]);

        let rows = which_key.desired_height(80);
        let screen = drawn(&mut which_key, 80, rows);

        assert!(rows > 0 && rows < 17, "17 commands share columns: {rows}");
        let text = screen.join("\n");
        assert!(text.contains("m  Choose the active model"), "{text}");
        let listed = Keymap::default().continuations(&[chord("ctrl+x")]).len();
        assert_eq!(listed, 17);
        assert!(
            screen.iter().any(|row| row.matches("  ").count() > 2),
            "a row holds two entries: {text}"
        );
    }

    #[test]
    fn a_narrow_terminal_gets_one_unclipped_column() {
        let ui = Shared::new(UiStore::default());
        let mut which_key = WhichKey::new(ui.clone());
        pressed(&ui, &["ctrl+x"]);

        let rows = which_key.desired_height(40);
        let screen = drawn(&mut which_key, 40, rows);

        let entries = Keymap::default().continuations(&[chord("ctrl+x")]);
        assert_eq!(screen.len(), entries.len(), "one entry per row");
        for (chord, entry) in entries {
            let line = format!("{chord}  {entry}");
            assert!(
                screen.iter().any(|row| row.contains(&line)),
                "{line:?} missing or clipped in {screen:#?}"
            );
        }
    }

    #[test]
    fn a_nested_group_is_listed_as_its_label() {
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Keymap(keymap_of(&[
            ("command.theme", "<leader>t y"),
            ("command.mode", "<leader>t o"),
        ])));
        let mut which_key = WhichKey::new(ui.clone());
        pressed(&ui, &["ctrl+x"]);

        let rows = which_key.desired_height(80);
        let text = drawn(&mut which_key, 80, rows).join("\n");

        assert!(text.contains("t  +command"), "{text}");
    }

    #[test]
    fn a_prefix_nothing_continues_wants_no_rows() {
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut()
            .dispatch(UiAction::Keymap(keymap_of(&[("leader", "none")])));
        let mut which_key = WhichKey::new(ui.clone());
        pressed(&ui, &["ctrl+x"]);

        assert_eq!(which_key.desired_height(80), 0);
    }

    #[test]
    fn drawing_twice_gives_the_same_buffer() {
        let ui = Shared::new(UiStore::default());
        let mut which_key = WhichKey::new(ui.clone());
        pressed(&ui, &["ctrl+x"]);
        let rows = which_key.desired_height(80);

        let first = drawn(&mut which_key, 80, rows);
        let page = which_key.current_rows(80);
        let second = drawn(&mut which_key, 80, rows);

        assert_eq!(first, second);
        assert!(Arc::ptr_eq(&page, &which_key.current_rows(80)));
    }

    #[test]
    fn nothing_pending_wants_no_rows_and_a_long_page_is_capped() {
        let ui = Shared::new(UiStore::default());
        let mut which_key = WhichKey::new(ui.clone());
        assert_eq!(which_key.desired_height(80), 0);

        pressed(&ui, &["ctrl+x"]);
        assert!(which_key.desired_height(80) > 0);
        // Too narrow for columns: one column, every entry kept (the footer clamps the height).
        assert_eq!(which_key.desired_height(10), 17);

        ui.borrow_mut().dispatch(UiAction::ClearPending);
        assert_eq!(which_key.desired_height(80), 0);
    }
}
