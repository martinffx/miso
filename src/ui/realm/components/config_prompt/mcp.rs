//! The MCP tab of the Config Prompt: the root's MCP servers and its `.mcp.json`, read from the
//! Agent Store.
//!
//! The list has one option row for each server and one for the file. Enter opens a row's details
//! in place of the list and Esc goes back. A detail view holds the name of what it shows, not a
//! position, so it follows its server while the state changes and returns to the list when that
//! server, or the file, is gone. The rows are derived from the published state in a `Memo`, and
//! nothing of it is copied. The state is the root's, so a Subagent's view shows the same servers.

use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::types::{McpServerState, McpState, McpStatus};
use crate::config::ProjectServersSummary;
use crate::identity::Same;
use crate::ui::component::Memo;
use crate::ui::store::agent::{mcp_state, project_servers};
use crate::ui::views::mcp_servers::{answer_text, counted, server_lines, source_name, status_text};
use crate::ui::views::text::one_line;

const DOCS: &str = "docs/usage.md#mcp-servers";

/// What a row of the list stands for, and what a detail view follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Entry {
    Server(ServerName),
    File,
}

/// The published state the tab is built from, by pointer.
type Deps = (Option<Arc<McpState>>, Option<Arc<ProjectServersSummary>>);

/// One row of the list and what its details say.
struct Row {
    entry: Entry,
    label: String,
    detail: Vec<BodyLine>,
}

/// The list and the details behind it.
#[derive(Default)]
struct Rows {
    /// Above the options: the note for an empty list, and the faults that are no server's status.
    body: Vec<BodyLine>,
    rows: Vec<Row>,
}

#[derive(Default)]
pub(super) struct McpTab {
    rows: Memo<Deps, Rows>,
    /// What the tab was last built for, so a change to the state rebuilds it.
    seen: Deps,
}

impl ConfigPrompt {
    fn mcp_deps(&self) -> Deps {
        let agent = self.agent.borrow();
        (mcp_state(&agent), project_servers(&agent))
    }

    /// Whether the published MCP state moved since the tab was last built; true once per move.
    pub(super) fn mcp_moved(&mut self) -> bool {
        let deps = self.mcp_deps();
        if deps.same(&self.mcp.seen) {
            return false;
        }
        self.mcp.seen = deps;
        true
    }

    /// The tab: the list, or the details of the entry a view follows. A view whose entry is gone
    /// is dropped, which shows the list.
    pub(super) fn mcp_tab(&mut self) -> PromptTab<TabKey> {
        let deps = self.mcp_deps();
        let rows = self.mcp.rows.get(deps, build);
        let following = match self.views.get(&TabKey::Mcp) {
            Some(View::McpDetail(entry)) => Some(entry.clone()),
            _ => None,
        };
        let shown = following
            .as_ref()
            .and_then(|entry| rows.rows.iter().find(|row| row.entry == *entry));
        if following.is_some() && shown.is_none() {
            self.views.remove(&TabKey::Mcp);
        }
        self.mcp_entries = rows.rows.iter().map(|row| row.entry.clone()).collect();
        let (body, options) = match shown {
            Some(row) => (row.detail.clone(), Vec::new()),
            None => (
                rows.body.clone(),
                rows.rows
                    .iter()
                    .map(|row| PromptOption {
                        label: row.label.clone(),
                        description: None,
                    })
                    .collect(),
            ),
        };
        let mut tab = tab(TabKey::Mcp, body, options);
        tab.banner = self
            .config
            .as_deref()
            .and_then(|config| banner(TabKey::Mcp, config));
        tab
    }

    /// Enter on a row of the list opens its details.
    pub(super) fn mcp_commit(&mut self, option: usize) {
        if matches!(self.view_of(TabKey::Mcp), View::McpDetail(_)) {
            return;
        }
        if let Some(entry) = self.mcp_entries.get(option).cloned() {
            self.views.insert(TabKey::Mcp, View::McpDetail(entry));
            self.refresh();
        }
    }

    /// Esc in the details: the list again, with the cursor on the row that was open.
    pub(super) fn mcp_back(&mut self, entry: &Entry) {
        self.refresh();
        let at = self
            .mcp_entries
            .iter()
            .position(|listed| listed == entry)
            .unwrap_or(0);
        self.panel.set_draft(TabKey::Mcp, at, String::new());
    }
}

fn build(deps: &Deps) -> Rows {
    let (state, file) = deps;
    let servers = state.as_deref().map_or(&[][..], |state| &state.servers[..]);
    let mut rows: Vec<Row> = servers.iter().map(server_row).collect();
    rows.extend(file.as_deref().map(file_row));
    let mut body = Vec::new();
    if rows.is_empty() {
        body.push(BodyLine::strong("No MCP servers"));
        body.push(BodyLine::muted(format!(
            "Define them in miso.toml or a repo's .mcp.json. See {DOCS}."
        )));
    }
    for problem in state.iter().flat_map(|state| &state.problems) {
        body.push(BodyLine::strong(format!(
            "MCP {}: {}",
            one_line(&problem.label),
            one_line(&problem.reason)
        )));
    }
    Rows { body, rows }
}

fn server_row(server: &McpServerState) -> Row {
    let name = one_line(server.name.as_str());
    let pending = if server.pending {
        " · change pending"
    } else {
        ""
    };
    let (status, error) = match &server.status {
        McpStatus::Failed(reason) => ("failed".to_owned(), Some(one_line(reason))),
        _ => (status_text(server), None),
    };
    let mut detail = vec![
        BodyLine::strong(name.clone()),
        BodyLine::strong(format!("source: {}", source_name(server.source))),
        BodyLine::strong(format!("status: {status}{pending}")),
    ];
    detail.extend(error.map(|reason| BodyLine::strong(format!("error: {reason}"))));
    if let Some(summary) = &server.summary {
        detail.extend(server_lines(summary).into_iter().map(BodyLine::strong));
    }
    if server.tools.is_empty() {
        detail.push(BodyLine::strong("tools: none"));
    } else {
        detail.push(BodyLine::strong(format!(
            "tools: {}",
            counted(server.tools.len(), "tool")
        )));
        detail.extend(
            server
                .tools
                .iter()
                .map(|tool| BodyLine::strong(format!("  {}", one_line(tool)))),
        );
    }
    Row {
        entry: Entry::Server(server.name.clone()),
        label: format!(
            "{name} · {} · {}{pending}",
            source_name(server.source),
            status_text(server)
        ),
        detail,
    }
}

fn file_row(file: &ProjectServersSummary) -> Row {
    let answer = answer_text(file.answer);
    let listed = counted(file.servers.len(), "server");
    let mut detail = vec![
        BodyLine::strong(".mcp.json"),
        BodyLine::strong(format!("answer: {answer}")),
        BodyLine::strong(format!("lists: {listed}")),
    ];
    for server in &file.servers {
        detail.extend(server_lines(server).into_iter().map(BodyLine::strong));
    }
    Row {
        entry: Entry::File,
        label: format!(".mcp.json · {answer} · {listed}"),
        detail,
    }
}

#[cfg(test)]
mod tests;
