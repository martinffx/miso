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

    pub(super) fn on_key(&mut self, key: &KeyEvent) -> BodyOutcome {
        let rows = self.agents.borrow().child_rows();
        // Clamp first: the list can shrink between draws.
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        match key.code {
            Key::Esc => BodyOutcome::Close,
            Key::Up if self.selected == 0 => BodyOutcome::AboveFirstRow,
            Key::Up => {
                self.selected -= 1;
                BodyOutcome::Handled
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(rows.len().saturating_sub(1));
                BodyOutcome::Handled
            }
            Key::Enter => match self.selected_row(&rows) {
                Some(row) => BodyOutcome::Msg(UiMsg::InspectAgent(row.id)),
                None => BodyOutcome::Handled,
            },
            Key::Char(' ') => match self.selected_row(&rows) {
                Some(row) if matches!(row.state, ChildState::Running { .. }) => {
                    BodyOutcome::Msg(UiMsg::ToggleAgentHidden(row.id))
                }
                _ => BodyOutcome::Handled,
            },
            _ => BodyOutcome::Handled,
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
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Session,
    };
    use tuirealm::event::KeyModifiers;

    fn press(body: &mut AgentsBody, code: Key) -> BodyOutcome {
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
            BodyOutcome::AboveFirstRow
        ));
        assert!(matches!(press(&mut body, Key::Enter), BodyOutcome::Handled));
        assert!(matches!(
            press(&mut body, Key::Char(' ')),
            BodyOutcome::Handled
        ));
        assert!(matches!(press(&mut body, Key::Esc), BodyOutcome::Close));
    }

    fn child(root: &Session, definition: &str) -> Session {
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                root.id(),
                "spawn".into(),
                definition.into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                format!("{definition} label"),
            ),
        )
    }

    fn drawn(body: &mut AgentsBody) -> String {
        use tuirealm::ratatui::Terminal;
        use tuirealm::ratatui::backend::TestBackend;
        let mut terminal = Terminal::new(TestBackend::new(80, 8)).unwrap();
        terminal
            .draw(|frame| body.draw(frame, frame.area(), &UiTheme::default()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn removing_the_selected_child_moves_the_selection_to_the_remaining_one() {
        let mut root = Session::new();
        let first = child(&root, "first-agent");
        let second = child(&root, "second-agent");
        root.live_mut().put_child(first.clone());
        root.live_mut().put_child(second);
        let views = Shared::new(AgentViews::default());
        views.borrow_mut().sync(root.live().children());
        let mut body = AgentsBody::new(views.clone());
        press(&mut body, Key::Down);
        assert!(drawn(&mut body).contains("> "));

        // The second child goes away; only the first is listed again.
        let mut rest = Session::new();
        rest.live_mut().put_child(first.clone());
        views.borrow_mut().clear();
        views.borrow_mut().sync(rest.live().children());

        let text = drawn(&mut body);
        let marked = text.lines().filter(|line| line.contains("> ")).count();
        assert_eq!(marked, 1, "{text}");
        assert!(
            text.lines()
                .any(|line| line.contains("> ") && line.contains("first-agent label")),
            "{text}"
        );
        assert_eq!(
            press(&mut body, Key::Enter),
            BodyOutcome::Msg(UiMsg::InspectAgent(first.id()))
        );
    }
}
