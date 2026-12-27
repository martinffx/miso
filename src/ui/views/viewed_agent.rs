//! The Viewed Agent as the Composer deals with it: stepping the view along the Agent List, the
//! keys while the list has them, and what the Composer shows of a Viewed Subagent.

use crate::ui::components::agent_header::identity_color;
use crate::ui::components::projection::truncate_to_display_width;
use crate::ui::components::text::one_line;
use crate::ui::components::theme::UiTheme;
use crate::ui::realm::agents::agent_rows;
use crate::ui::store::agent::{AgentState, child};
use crate::ui::store::screen::{Keys, current};
use crate::ui::store::ui::{UiAction, inspected};
use crate::ui::store::{AgentStore, Shared, UiStore};
use tuirealm::event::Event;
use tuirealm::event::Key;
use tuirealm::event::NoUserEvent;
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Span};
use tuirealm::ratatui::widgets::Paragraph;
use uuid::Uuid;

/// Views the agent a step along the Agent List from the Viewed Agent: Down from main views the
/// first Subagent and Down from the last stays; Up from the first returns to main and Up in main
/// does nothing. A Subagent the list no longer shows returns to main.
pub(crate) fn step_view(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, down: bool) {
    let viewed = ui.borrow().select(inspected);
    let rows = agent_rows(agent.borrow().state(), viewed);
    let next = match viewed {
        None if down => match rows.first() {
            Some(first) => Some(*first),
            None => return,
        },
        None => return,
        Some(viewed) => match rows.iter().position(|id| *id == viewed) {
            Some(at) if down => match rows.get(at + 1) {
                Some(next) => Some(*next),
                None => return,
            },
            Some(at) => at.checked_sub(1).map(|before| rows[before]),
            None => None,
        },
    };
    ui.borrow_mut().dispatch(UiAction::Inspect(next));
}

/// A key or paste while the Agent List has the keys, handled before the Composer sees it. Up and
/// Down switch the Viewed Agent along the list, Enter gives the keys to the Composer of the agent
/// in view and Esc also returns to main; each is consumed, and `true` is returned. Any other key
/// or paste gives the keys to the Composer and returns `false`, so the Composer takes it as its
/// own: a typed character is kept. An event that is no input, and every event while the list
/// does not have the keys, changes nothing.
pub(crate) fn agent_list_key(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    ev: &Event<NoUserEvent>,
) -> bool {
    if ui.borrow().select(|ui| current(&agent.borrow(), ui).keys) != Keys::AgentList {
        return false;
    }
    let code = match ev {
        Event::Keyboard(key) if key.modifiers.is_empty() => Some(key.code),
        Event::Keyboard(_) | Event::Paste(_) => None,
        _ => return false,
    };
    match code {
        Some(Key::Up) => step_view(agent, ui, false),
        Some(Key::Down) => step_view(agent, ui, true),
        Some(Key::Esc) => {
            ui.borrow_mut().dispatch(UiAction::Inspect(None));
            ui.borrow_mut().dispatch(UiAction::BlurList);
        }
        Some(Key::Enter) => ui.borrow_mut().dispatch(UiAction::BlurList),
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
