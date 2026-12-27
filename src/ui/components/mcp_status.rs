//! The MCP status rows: `Connecting to MCP servers…` while any server connects, then one row for
//! each server that failed and each MCP Problem, with its name and reason.
//!
//! The rows are built from the root's live MCP state, which is shared by pointer, so they are
//! rebuilt only when it changes. Nothing is shown for a root with no MCP Servers and no problems,
//! or once every server is connected with no problems.

use crate::agent::types::{McpState, McpStatus};
use crate::ui::components::Memo;
use crate::ui::components::mcp_servers::problem_text;
use crate::ui::components::projection::truncate_to_display_width;
use crate::ui::components::text::one_line;
use crate::ui::components::theme::UiTheme;
use ratatui::text::Line;
use std::sync::Arc;

/// Most rows the status asks for, the `+N more` row included. A root with dozens of problems
/// still takes only this many.
pub(crate) const MAX_ROWS: u16 = 5;

const CONNECTING: &str = "Connecting to MCP servers…";

/// One row before it is cut to a width.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    text: String,
    failure: bool,
}

/// `text` is safe to draw and fits one row but for its width.
fn failure(text: String) -> Row {
    Row {
        text,
        failure: true,
    }
}

fn rows(state: &McpState) -> Vec<Row> {
    let connecting = state
        .servers
        .iter()
        .any(|server| server.status == McpStatus::Connecting);
    let connecting = connecting.then(|| Row {
        text: CONNECTING.into(),
        failure: false,
    });
    let failed = state
        .servers
        .iter()
        .filter_map(|server| match &server.status {
            // A server may have written its reason, so it is cleaned.
            McpStatus::Failed(reason) => Some(failure(format!(
                "MCP {}: {}",
                server.name.as_str(),
                one_line(reason)
            ))),
            McpStatus::Connecting | McpStatus::Connected | McpStatus::Disabled => None,
        });
    let problems = state
        .problems
        .iter()
        .map(|problem| failure(problem_text(problem)));
    connecting
        .into_iter()
        .chain(failed)
        .chain(problems)
        .collect()
}

/// The rows kept in a `Memo` keyed on the live MCP state.
#[derive(Default)]
pub(crate) struct McpStatusView {
    rows: Memo<Option<Arc<McpState>>, Vec<Row>>,
}

impl McpStatusView {
    /// Rows wanted, 0 when there is nothing to show.
    pub(crate) fn desired_height(&mut self, state: &Option<Arc<McpState>>) -> u16 {
        let wanted = self.rows(state).len();
        u16::try_from(wanted).map_or(MAX_ROWS, |wanted| wanted.min(MAX_ROWS))
    }

    /// The rows that fit `height` rows of `width` columns. When there are more rows than fit, the
    /// last one says how many were left out.
    pub(crate) fn lines(
        &mut self,
        state: &Option<Arc<McpState>>,
        (width, height): (u16, u16),
        theme: &UiTheme,
    ) -> Vec<Line<'static>> {
        let rows = self.rows(state);
        let height = usize::from(height);
        let kept = if rows.len() <= height {
            rows.len()
        } else {
            height.saturating_sub(1)
        };
        let mut lines: Vec<Line<'static>> = rows[..kept]
            .iter()
            .map(|row| {
                let style = if row.failure {
                    theme.error_accent
                } else {
                    theme.muted
                };
                Line::styled(
                    truncate_to_display_width(&row.text, usize::from(width)),
                    style,
                )
            })
            .collect();
        if kept < rows.len() && height > 0 {
            lines.push(Line::styled(
                truncate_to_display_width(
                    &format!("+{} more", rows.len() - kept),
                    usize::from(width),
                ),
                theme.muted,
            ));
        }
        lines
    }

    fn rows(&mut self, state: &Option<Arc<McpState>>) -> &[Row] {
        self.rows.get(state.clone(), |state| {
            state.as_deref().map(rows).unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::McpServerState;
    use crate::config::McpProblem;
    use crate::ui::components::theme::default_theme;

    fn server(name: &str, status: McpStatus) -> McpServerState {
        McpServerState::new(name, status)
    }

    fn problem(label: &str, reason: &str) -> McpProblem {
        McpProblem {
            label: label.into(),
            reason: reason.into(),
        }
    }

    fn state(servers: Vec<McpServerState>, problems: Vec<McpProblem>) -> Option<Arc<McpState>> {
        Some(Arc::new(McpState { servers, problems }))
    }

    /// What the view draws in `height` rows of `width` columns, as plain text.
    fn drawn(state: &Option<Arc<McpState>>, size: (u16, u16)) -> Vec<String> {
        let mut view = McpStatusView::default();
        text(&view.lines(state, size, &default_theme()))
    }

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn connecting_servers_say_so_once() {
        let state = state(
            vec![
                server("docs", McpStatus::Connecting),
                server("git", McpStatus::Connecting),
                server("ok", McpStatus::Connected),
            ],
            vec![],
        );
        assert_eq!(drawn(&state, (60, 5)), ["Connecting to MCP servers…"]);
    }

    #[test]
    fn nothing_is_drawn_without_servers_or_once_all_are_connected() {
        let mut view = McpStatusView::default();
        let connected = state(vec![server("docs", McpStatus::Connected)], vec![]);
        let disabled = state(vec![server("docs", McpStatus::Disabled)], vec![]);
        for state in [None, state(vec![], vec![]), connected, disabled] {
            assert_eq!(view.desired_height(&state), 0);
            assert!(view.lines(&state, (60, 5), &default_theme()).is_empty());
        }
    }

    #[test]
    fn a_disabled_server_has_no_row_beside_a_failed_one() {
        let state = state(
            vec![
                server("docs", McpStatus::Disabled),
                server("git", McpStatus::Failed("timed out".into())),
            ],
            vec![],
        );
        assert_eq!(drawn(&state, (60, 5)), ["MCP git: timed out"]);
    }

    #[test]
    fn a_failed_server_and_a_problem_are_named_with_their_reasons() {
        let state = state(
            vec![
                server("docs", McpStatus::Connected),
                server("git", McpStatus::Failed("timed out".into())),
            ],
            vec![problem("bad", "needs a command or a url")],
        );
        assert_eq!(
            drawn(&state, (60, 5)),
            ["MCP git: timed out", "MCP bad: needs a command or a url"]
        );
    }

    #[test]
    fn a_failure_shows_below_the_connecting_line_until_the_others_connect() {
        let state = state(
            vec![
                server("git", McpStatus::Failed("timed out".into())),
                server("docs", McpStatus::Connecting),
            ],
            vec![],
        );
        assert_eq!(
            drawn(&state, (60, 5)),
            ["Connecting to MCP servers…", "MCP git: timed out"]
        );
    }

    #[test]
    fn many_problems_take_a_bounded_number_of_rows_and_say_how_many_more() {
        let problems = (0..40)
            .map(|index| problem(&format!("tool{index}"), "not offered"))
            .collect();
        let state = state(vec![], problems);
        let mut view = McpStatusView::default();
        assert_eq!(view.desired_height(&state), MAX_ROWS);
        let rows = text(&view.lines(&state, (60, MAX_ROWS), &default_theme()));
        assert_eq!(rows.len(), usize::from(MAX_ROWS));
        assert_eq!(rows[0], "MCP tool0: not offered");
        assert_eq!(rows[usize::from(MAX_ROWS) - 1], "+36 more");

        // Fewer rows than wanted still count every entry that is left out.
        let rows = text(&view.lines(&state, (60, 2), &default_theme()));
        assert_eq!(rows, ["MCP tool0: not offered", "+39 more"]);
    }

    #[test]
    fn server_written_text_is_cleaned_and_kept_to_one_row_cut_to_the_width() {
        let state = state(
            vec![server(
                "git",
                McpStatus::Failed("bad\u{1b}[31mred\nsecond\u{7}line".into()),
            )],
            vec![problem("a\tb", "x".repeat(100).as_str())],
        );
        let rows = drawn(&state, (30, 5));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], "MCP git: badred secondline");
        assert!(
            rows.iter()
                .all(|row| !row.contains(['\u{1b}', '\u{7}', '\n', '\t']))
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 30));
    }

    #[test]
    fn drawing_twice_gives_the_same_rows_and_a_new_state_gives_new_ones() {
        let mut view = McpStatusView::default();
        let first = state(
            vec![server("git", McpStatus::Failed("down".into()))],
            vec![],
        );
        let theme = default_theme();
        let a = view.lines(&first, (40, 3), &theme);
        let b = view.lines(&first, (40, 3), &theme);
        assert_eq!(a, b, "drawing twice gives the same rows");
        assert_eq!(text(&a), ["MCP git: down"]);
        let second = state(
            vec![server("git", McpStatus::Failed("gone".into()))],
            vec![],
        );
        assert_eq!(
            text(&view.lines(&second, (40, 3), &theme)),
            ["MCP git: gone"]
        );
    }
}
