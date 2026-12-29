//! The Viewed Agent as the Composer deals with it: the keys while the Agent List
//! has them, and what the Composer shows of a Viewed Subagent.

use crate::agents::agent_rows;
use miso_core::view_state::ListCursor;
use miso_ui_components::agent_header::identity_color;
use miso_ui_components::projection::truncate_to_display_width;
use miso_ui_components::text::one_line;
use miso_ui_components::theme::UiTheme;
use miso_ui_store::agent::{AgentState, child};
use miso_ui_store::screen::{Keys, current, highlighted};
use miso_ui_store::ui::{UiAction, inspected};
use miso_ui_store::{AgentStore, Shared, UiStore};
use tuirealm::event::Event;
use tuirealm::event::Key;
use tuirealm::event::NoUserEvent;
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Span};
use tuirealm::ratatui::widgets::Paragraph;
use uuid::Uuid;

/// Moves the Agent List's cursor a row: Down on the last row stays, and Up from main gives the
/// keys back to the Composer. The Viewed Agent does not change.
fn step_cursor(agent: &AgentStore, ui: &Shared<UiStore>, cursor: ListCursor, down: bool) {
    let viewed = ui.borrow().select(inspected);
    let rows = agent_rows(agent.state(), viewed, Some(cursor));
    let at = cursor
        .child()
        .and_then(|id| rows.iter().position(|row| *row == id));
    let next = match (at, down) {
        (None, false) => return ui.borrow_mut().dispatch(UiAction::BlurList),
        (None, true) => rows.first(),
        (Some(at), true) => rows.get(at + 1),
        (Some(at), false) => at.checked_sub(1).and_then(|before| rows.get(before)),
    };
    let next = match next {
        Some(id) => ListCursor::Child(*id),
        None if down => return,
        None => ListCursor::Main,
    };
    ui.borrow_mut().dispatch(UiAction::MoveListCursor(next));
}

/// A key or paste while the Agent List has the keys, handled before the Composer sees it. Up and
/// Down move the cursor along the list, Enter views the highlighted agent and gives the keys to
/// its Composer, and Esc gives them to the Composer of the Viewed Agent; each is consumed, and
/// `true` is returned. Any other key or paste gives the keys to the Composer of the Viewed Agent
/// and returns `false`, so the Composer takes it as its own: a typed character is kept. An event
/// that is no input, and every event while the list does not have the keys, changes nothing.
pub(crate) fn agent_list_key(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    ev: &Event<NoUserEvent>,
) -> bool {
    let agent = agent.borrow();
    if ui.borrow().select(|ui| current(&agent, ui).keys) != Keys::AgentList {
        return false;
    }
    let Some(cursor) = ui.borrow().select(|ui| highlighted(agent.state(), ui)) else {
        return false;
    };
    let code = match ev {
        Event::Keyboard(key) if key.modifiers.is_empty() => Some(key.code),
        Event::Keyboard(_) | Event::Paste(_) => None,
        _ => return false,
    };
    match code {
        Some(Key::Up) => step_cursor(&agent, ui, cursor, false),
        Some(Key::Down) => step_cursor(&agent, ui, cursor, true),
        Some(Key::Enter) => {
            ui.borrow_mut().dispatch(UiAction::Inspect(cursor.child()));
            ui.borrow_mut().dispatch(UiAction::BlurList);
        }
        Some(Key::Esc) => ui.borrow_mut().dispatch(UiAction::BlurList),
        _ => {
            ui.borrow_mut().dispatch(UiAction::BlurList);
            return false;
        }
    }
    true
}

/// What the Composer shows of the Viewed Subagent: who a message goes to.
pub(crate) struct ViewedAgent {
    name: String,
    label: String,
    style: Style,
}

impl ViewedAgent {
    /// The Subagent `id` as the root lists it, or `None` for main and a Subagent it does not list.
    pub(crate) fn of(agent: &AgentState, id: Option<Uuid>, theme: &UiTheme) -> Option<Self> {
        let delegation = child(agent, id?)?.session().delegation()?;
        Some(Self {
            name: one_line(&delegation.definition),
            label: one_line(&delegation.label),
            style: Style::default().fg(identity_color(
                &delegation.definition,
                delegation.color,
                theme,
            )),
        })
    }

    /// What the empty Composer says.
    fn placeholder(&self) -> String {
        format!("Message @{}…", self.name)
    }

    /// Draws the placeholder on the first row of the Composer's text `area`, after the cursor.
    pub(crate) fn draw_placeholder(&self, frame: &mut Frame, area: Rect, style: Style) {
        let after_cursor = Rect::new(area.x + 1, area.y, area.width.saturating_sub(1), 1);
        frame.render_widget(
            Paragraph::new(self.placeholder()).style(style),
            after_cursor,
        );
    }

    /// The Composer's top border, `width` wide, with the label in it in the agent's colour.
    pub(crate) fn border(&self, width: u16, border: Style) -> Line<'static> {
        let width = usize::from(width);
        let label = truncate_to_display_width(&self.label, width.saturating_sub(4));
        let used = 3 + Span::raw(label.as_str()).width();
        Line::from(vec![
            Span::styled("─ ", border),
            Span::styled(label, self.style),
            Span::styled(
                format!(" {}", "─".repeat(width.saturating_sub(used))),
                border,
            ),
        ])
    }
}

#[cfg(test)]
pub(super) mod tests;
