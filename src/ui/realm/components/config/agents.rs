//! The Agents tab body: the root Session's children with their status. Enter inspects a child,
//! Space hides or shows a running one.

use super::BodyOutcome;
use crate::ui::realm::agents::{AgentViews, ChildRow, ChildState};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::Shared;
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::badge;
use tuirealm::event::{Key, KeyEvent};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Span};
use tuirealm::ratatui::widgets::Paragraph;

/// What the body made of a key: an outcome for the panel, or a message for the Model.
pub(super) enum AgentsKey {
    Body(BodyOutcome),
    Msg(UiMsg),
}

pub(super) struct AgentsBody {
    agents: Shared<AgentViews>,
    selected: usize,
}

impl AgentsBody {
    pub(super) fn new(agents: Shared<AgentViews>) -> Self {
        Self {
            agents,
            selected: 0,
        }
    }

    fn selected_row(&self, rows: &[ChildRow]) -> Option<ChildRow> {
        rows.get(self.selected.min(rows.len().saturating_sub(1)))
            .cloned()
    }

    pub(super) fn on_key(&mut self, key: &KeyEvent) -> AgentsKey {
        let rows = self.agents.borrow().child_rows();
        // Clamp first: the list can shrink between draws.
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        match key.code {
            Key::Esc => AgentsKey::Body(BodyOutcome::Close),
            Key::Up if self.selected == 0 => AgentsKey::Body(BodyOutcome::AboveFirstRow),
            Key::Up => {
                self.selected -= 1;
                AgentsKey::Body(BodyOutcome::Handled)
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(rows.len().saturating_sub(1));
                AgentsKey::Body(BodyOutcome::Handled)
            }
            Key::Enter => match self.selected_row(&rows) {
                Some(row) => AgentsKey::Msg(UiMsg::InspectAgent(row.id)),
                None => AgentsKey::Body(BodyOutcome::Handled),
            },
            Key::Char(' ') => match self.selected_row(&rows) {
                Some(row) if matches!(row.state, ChildState::Running { .. }) => {
                    AgentsKey::Msg(UiMsg::ToggleAgentHidden(row.id))
                }
                _ => AgentsKey::Body(BodyOutcome::Handled),
            },
            _ => AgentsKey::Body(BodyOutcome::Handled),
        }
    }

    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &UiTheme) {
        let rows = self.agents.borrow().child_rows();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        let mut lines = Vec::new();
        if rows.is_empty() {
            lines.push(Line::styled("No agents", theme.secondary));
        }
        for (at, row) in rows.iter().enumerate() {
            let marker = if at == self.selected { "> " } else { "  " };
            let status = match row.state {
                ChildState::Running { hidden: true } => "running · hidden".to_string(),
                ChildState::Running { hidden: false } => "running · visible".to_string(),
                ChildState::Settled(status) => status.to_string(),
            };
            let label_style = if at == self.selected {
                theme.accent_bold
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(marker, label_style),
                badge(&row.definition, row.color, theme),
                Span::raw(" "),
                Span::styled(row.label.clone(), label_style),
                Span::styled(format!(" - {status}"), theme.secondary),
            ]));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "↑↓ select · Enter inspect · Space hide/show · Esc close",
            theme.secondary,
        ));
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::event::KeyModifiers;

    fn press(body: &mut AgentsBody, code: Key) -> AgentsKey {
        body.on_key(&KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn with_no_children_up_leaves_for_the_tab_row_and_enter_and_space_do_nothing() {
        let mut body = AgentsBody::new(Shared::default());
        assert!(matches!(
            press(&mut body, Key::Up),
            AgentsKey::Body(BodyOutcome::AboveFirstRow)
        ));
        assert!(matches!(
            press(&mut body, Key::Enter),
            AgentsKey::Body(BodyOutcome::Handled)
        ));
        assert!(matches!(
            press(&mut body, Key::Char(' ')),
            AgentsKey::Body(BodyOutcome::Handled)
        ));
        assert!(matches!(
            press(&mut body, Key::Esc),
            AgentsKey::Body(BodyOutcome::Close)
        ));
    }
}
