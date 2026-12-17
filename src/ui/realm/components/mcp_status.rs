//! The MCP Status Rows Component: what the root's MCP servers are doing while they start, and
//! each one that failed.

use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::mcp_state;
use crate::ui::store::ui::theme;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::McpStatusView;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selects the root's MCP state in its draw and when measured; the rows are a `Memo` keyed on it.
/// The Agent Inspector does not draw it: the state belongs to the root.
pub(crate) struct McpStatusRows {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: McpStatusView,
}

impl McpStatusRows {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: McpStatusView::default(),
        }
    }
}

impl Measure for McpStatusRows {
    fn desired_height(&mut self, _width: u16) -> u16 {
        self.view.desired_height(&mcp_state(&self.agent.borrow()))
    }
}

impl Component for McpStatusRows {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let state = mcp_state(&self.agent.borrow());
        let theme = self.ui.borrow().select(theme);
        let lines = self.view.lines(&state, (area.width, area.height), &theme);
        frame.render_widget(Paragraph::new(lines), area);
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

impl AppComponent<UiMsg, NoUserEvent> for McpStatusRows {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::mcp_permissions::ServerName;
    use crate::agent::types::{LiveChange, McpServerState, McpState, McpStatus};
    use crate::config::McpProblem;
    use crate::ui::store::test_support::LiveFixture;
    use std::sync::Arc;

    fn mcp(servers: &[(&str, McpStatus)], problems: &[(&str, &str)]) -> LiveChange {
        LiveChange::Mcp(Arc::new(McpState {
            servers: servers
                .iter()
                .map(|(name, status)| McpServerState {
                    name: ServerName::try_from(name.to_string()).unwrap(),
                    status: status.clone(),
                })
                .collect(),
            problems: problems
                .iter()
                .map(|(label, reason)| McpProblem {
                    label: (*label).into(),
                    reason: (*reason).into(),
                })
                .collect(),
        }))
    }

    /// The rows drawn into a `width` by `height` buffer, and the buffer itself.
    fn drawn(
        rows: &mut McpStatusRows,
        (width, height): (u16, u16),
    ) -> (Vec<String>, ratatui::buffer::Buffer) {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| rows.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        (text, buffer)
    }

    fn rows_over(live: &LiveFixture) -> (McpStatusRows, Shared<AgentStore>) {
        let agent = Shared::new(live.store());
        let rows = McpStatusRows::new(agent.clone(), Shared::new(UiStore::default()));
        (rows, agent)
    }

    fn publish(agent: &Shared<AgentStore>) {
        let mut store = agent.borrow_mut();
        store.drain_inbound();
        store.pin_root();
    }

    #[test]
    fn a_root_without_servers_takes_no_rows_and_draws_nothing() {
        let live = LiveFixture::new();
        let (mut rows, _agent) = rows_over(&live);
        assert_eq!(rows.desired_height(40), 0);
        assert_eq!(drawn(&mut rows, (40, 3)).0, ["", "", ""]);
    }

    #[test]
    fn the_status_follows_the_servers_from_connecting_to_failed_and_then_to_nothing() {
        let mut live = LiveFixture::new();
        let (mut rows, agent) = rows_over(&live);

        live.live_change(mcp(
            &[
                ("docs", McpStatus::Connecting),
                ("git", McpStatus::Connecting),
            ],
            &[],
        ));
        publish(&agent);
        assert_eq!(rows.desired_height(40), 1);
        assert_eq!(drawn(&mut rows, (40, 3)).0[0], "Connecting to MCP servers…");

        live.live_change(mcp(
            &[
                ("docs", McpStatus::Connected),
                ("git", McpStatus::Failed("timed out".into())),
            ],
            &[("bad", "needs a command or a url")],
        ));
        publish(&agent);
        assert_eq!(rows.desired_height(40), 2);
        assert_eq!(
            drawn(&mut rows, (40, 3)).0,
            [
                "MCP git: timed out",
                "MCP bad: needs a command or a url",
                ""
            ]
        );

        live.live_change(mcp(&[("docs", McpStatus::Connected)], &[]));
        publish(&agent);
        assert_eq!(rows.desired_height(40), 0);
    }

    #[test]
    fn drawing_twice_gives_the_same_buffer() {
        let mut live = LiveFixture::new();
        let (mut rows, agent) = rows_over(&live);
        live.live_change(mcp(
            &[("git", McpStatus::Failed("timed out".into()))],
            &[("bad", "gone")],
        ));
        publish(&agent);
        let first = drawn(&mut rows, (40, 4)).1;
        let second = drawn(&mut rows, (40, 4)).1;
        assert_eq!(first, second);
        // A publish that moves nothing else keeps the pointer, so the selector reports it
        // unchanged.
        let before = mcp_state(&agent.borrow());
        publish(&agent);
        assert!(crate::identity::Same::same(
            &before,
            &mcp_state(&agent.borrow())
        ));
    }
}
