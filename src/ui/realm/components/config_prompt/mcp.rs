//! The MCP tab of the Config Prompt: the root's MCP servers and its `.mcp.json`, read from the
//! Agent Store.
//!
//! The list has one option row for each server and one for the file. Enter opens a row's details
//! in place of the list, with what can be done as its options, and Esc goes back. A detail view
//! holds the name of what it shows, not a position, so it follows its server while the state
//! changes and returns to the list when that server, or that version of the file, is gone.
//!
//! An option holds the request it sends, naming the server or the hash of the file that was shown.
//! When the options come to stand for something else, whatever changed them, the tab starts over:
//! it takes no choice until it has been drawn again and the dwell has passed, so a key on its way
//! never lands on a choice the user did not see. The state is the root's, so a Subagent's view
//! shows the same servers, with nothing to choose in their details.

use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::types::{McpServerState, McpState, McpStatus};
use crate::config::mcp::ServerSource;
use crate::config::{FileHash, ProjectServersSummary, ServerAnswer};
use crate::identity::Same;
use crate::ui::component::Memo;
use crate::ui::realm::components::project_servers_prompt::{
    DONT_START, START, WHEN_STARTED, question, send_answer,
};
use crate::ui::store::agent::{mcp_state, project_servers};
use crate::ui::store::screen;
use crate::ui::views::mcp_servers::{answer_text, counted, server_lines, source_name, status_text};
use crate::ui::views::text::one_line;
use std::path::Path;

const DOCS: &str = "docs/usage.md#mcp-servers";

/// What a row of the list stands for, and what a detail view follows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Server(ServerName),
    /// One version of the `.mcp.json`.
    File(FileHash),
}

/// What choosing an option does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Open(Entry),
    Reconnect(ServerName),
    Enable(ServerName, bool),
    Answer(FileHash, ServerAnswer),
}

impl Pick {
    fn option(self, label: impl Into<String>) -> (Self, PromptOption) {
        let option = PromptOption {
            label: label.into(),
            description: None,
        };
        (self, option)
    }
}

/// What the tab is built from, the published state by pointer.
struct Deps {
    state: Option<Arc<McpState>>,
    file: Option<Arc<ProjectServersSummary>>,
    /// A Subagent is the Viewed Agent, so there is nothing to choose.
    read_only: bool,
}

impl Same for Deps {
    fn same(&self, other: &Self) -> bool {
        self.state.same(&other.state)
            && self.file.same(&other.file)
            && self.read_only == other.read_only
    }
}

/// One row of the list and its details.
struct Row {
    entry: Entry,
    label: String,
    /// What a server would run, as shown: its options stand for this definition, not only its name.
    definition: Vec<String>,
    detail: Vec<BodyLine>,
    /// How many leading lines of `detail` must have been on screen before a choice counts.
    required_lines: usize,
    picks: Vec<(Pick, PromptOption)>,
}

/// The list and the details behind it.
struct Rows {
    /// Above the options: the note for an empty list, and the faults that are no server's status.
    body: Vec<BodyLine>,
    rows: Vec<Row>,
}

#[derive(Default)]
pub(super) struct McpTab {
    rows: Memo<Deps, Rows>,
    /// The entry whose details are shown in place of the list.
    detail: Option<Entry>,
    /// What each option on the panel does, in order, and the definition of the server it is for.
    picks: Vec<Pick>,
    definition: Vec<String>,
}

impl McpTab {
    pub(super) fn is_open(&self) -> bool {
        self.detail.is_some()
    }

    pub(super) fn close(&mut self) {
        self.detail = None;
    }

    fn rows(&self) -> &[Row] {
        self.rows.cached().map_or(&[], |rows| &rows.rows)
    }

    fn shown(&self) -> Option<&Row> {
        let entry = self.detail.as_ref()?;
        self.rows().iter().find(|row| row.entry == *entry)
    }

    /// Whether the details ask the user to read before choosing, which is where the choice starts
    /// a repo's servers.
    pub(super) fn must_be_read(&self) -> bool {
        self.shown().is_some_and(|row| row.required_lines > 0)
    }

    /// Whether the details are open on an entry that is gone.
    pub(super) fn lost_its_entry(&self) -> bool {
        self.is_open() && self.shown().is_none()
    }

    /// The footer, and the one for when the content does not fit.
    pub(super) fn footers(&self) -> [String; 2] {
        let (enter, esc) = if self.is_open() {
            ("Enter choose · ", "Esc back")
        } else {
            ("Enter open · ", "Esc close")
        };
        let enter = if self.picks.is_empty() { "" } else { enter };
        ["", "Ctrl-↑/↓ scroll · "].map(|scroll| format!("←/→ tab · {enter}{scroll}{esc}"))
    }
}

impl ConfigPrompt {
    fn mcp_deps(&self) -> Deps {
        let agent = self.agent.borrow();
        let ui = self.ui.borrow();
        Deps {
            state: mcp_state(&agent),
            file: project_servers(&agent),
            read_only: ui
                .select(|state| screen::current(&agent, state))
                .viewed()
                .is_some(),
        }
    }

    /// Builds the rows again if what they show moved, and says whether it did.
    pub(super) fn mcp_moved(&mut self) -> bool {
        let deps = self.mcp_deps();
        let mut moved = false;
        self.mcp.rows.get(deps, |deps| {
            moved = true;
            build(deps, &self.root)
        });
        moved
    }

    /// The tab: the details that are open, else the list.
    pub(super) fn mcp_tab(&mut self) -> PromptTab<TabKey> {
        let (body, required_lines, picks, definition) = match self.mcp.shown() {
            Some(row) => (
                row.detail.clone(),
                row.required_lines,
                row.picks.clone(),
                row.definition.clone(),
            ),
            None => {
                let open = |row: &Row| Pick::Open(row.entry.clone()).option(row.label.clone());
                let body = self.mcp.rows.cached().map(|rows| rows.body.clone());
                let picks = self.mcp.rows().iter().map(open).collect();
                (body.unwrap_or_default(), 0, picks, Vec::new())
            }
        };
        let (picks, options): (Vec<_>, Vec<_>) = picks.into_iter().unzip();
        if picks != self.mcp.picks || definition != self.mcp.definition {
            self.mcp.picks = picks;
            self.mcp.definition = definition;
            self.panel.restart(TabKey::Mcp);
        }
        let mut tab = tab(TabKey::Mcp, body, options);
        tab.required_lines = required_lines;
        tab.banner = self
            .config
            .as_deref()
            .and_then(|config| banner(TabKey::Mcp, config));
        tab
    }

    /// Enter: opens a row of the list, or asks for what an option of the details says. The details
    /// stay open, to show what becomes of it.
    pub(super) fn mcp_commit(&mut self, option: usize) {
        let Some(pick) = self.mcp.picks.get(option).cloned() else {
            return;
        };
        match pick {
            Pick::Open(entry) => {
                self.mcp.detail = Some(entry);
                self.refresh();
                self.panel.set_draft(TabKey::Mcp, 0, String::new());
            }
            Pick::Reconnect(name) => {
                self.agent.borrow_mut().reconnect_mcp_server(name);
            }
            Pick::Enable(name, on) => self.save(Setting::McpServerEnabled(name, on)),
            Pick::Answer(hash, answer) => {
                send_answer(&self.agent, &self.root, self.home.as_deref(), hash, answer);
            }
        }
    }

    /// Leaves the details: the list again, with the cursor on the row that was open. For the file
    /// that is its row whatever version it stands for now.
    pub(super) fn mcp_back(&mut self) {
        let Some(left) = self.mcp.detail.take() else {
            return;
        };
        self.refresh();
        let same_row = |row: &Row| match (&row.entry, &left) {
            (Entry::File(_), Entry::File(_)) => true,
            (listed, left) => listed == left,
        };
        let at = self.mcp.rows().iter().position(same_row).unwrap_or(0);
        self.panel.set_draft(TabKey::Mcp, at, String::new());
    }
}

fn build(deps: &Deps, root: &Path) -> Rows {
    let Deps { state, file, .. } = deps;
    let servers = state.as_deref().map_or(&[][..], |state| &state.servers[..]);
    let mut rows: Vec<Row> = servers.iter().map(server_row).collect();
    rows.extend(file.as_deref().map(|file| file_row(file, root, deps)));
    if deps.read_only {
        for row in &mut rows {
            row.picks.clear();
        }
    }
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

fn pending_text(pending: bool) -> &'static str {
    if pending { " · change pending" } else { "" }
}

fn server_row(server: &McpServerState) -> Row {
    let name = &server.name;
    let shown_name = one_line(name.as_str());
    let source = source_name(server.source);
    let pending = pending_text(server.pending);
    let (status, error) = match &server.status {
        McpStatus::Failed(reason) => ("failed".to_owned(), Some(one_line(reason))),
        _ => (status_text(server), None),
    };
    // The first line names the server.
    let definition = server
        .summary
        .as_ref()
        .map_or_else(|| vec![shown_name.clone()], server_lines);
    let mut detail = definition.clone();
    detail.push(format!("source: {source}"));
    detail.push(format!("status: {status}{pending}"));
    detail.extend(error.map(|reason| format!("error: {reason}")));
    if server.tools.is_empty() {
        detail.push("tools: none".to_owned());
    } else {
        detail.push("tools:".to_owned());
        detail.extend(
            server
                .tools
                .iter()
                .map(|tool| format!("  {}", one_line(tool))),
        );
    }
    // Only a miso.toml server can be turned off or on: the repo's file is answered as a whole.
    let from_miso = server.source == ServerSource::MisoToml;
    let disabled = server.status == McpStatus::Disabled;
    let mut picks = Vec::new();
    if !disabled {
        picks.push(Pick::Reconnect(name.clone()).option("Reconnect"));
    }
    if from_miso {
        let label = if disabled { "Enable" } else { "Disable" };
        picks.push(Pick::Enable(name.clone(), disabled).option(label));
    }
    Row {
        entry: Entry::Server(name.clone()),
        label: format!("{shown_name} · {source} · {}{pending}", status_text(server)),
        definition,
        detail: detail.into_iter().map(BodyLine::strong).collect(),
        required_lines: 0,
        picks,
    }
}

/// Whether the answer for `file` waits for the turn to end: a repo server still has to stop, be
/// replaced or be reconnected, or, approved, a server the file lists is not there yet. A server
/// that cannot start is a problem, so nothing waits for it.
fn answer_pending(file: &ProjectServersSummary, state: Option<&McpState>) -> bool {
    let servers = state.map_or(&[][..], |state| &state.servers[..]);
    let problems = state.map_or(&[][..], |state| &state.problems[..]);
    let changing = servers
        .iter()
        .any(|server| server.source == ServerSource::McpJson && server.pending);
    let missing = file.servers.iter().any(|listed| {
        servers.iter().all(|server| server.name != listed.name)
            && problems.iter().all(|it| it.label != listed.name.as_str())
    });
    changing || (file.answer == Some(ServerAnswer::Approved) && missing)
}

fn file_row(file: &ProjectServersSummary, root: &Path, deps: &Deps) -> Row {
    let answer = answer_text(file.answer);
    let listed = counted(file.servers.len(), "server");
    let pending = pending_text(answer_pending(file, deps.state.as_deref()));
    let mut detail = vec![
        BodyLine::strong(".mcp.json"),
        BodyLine::strong(format!("answer: {answer}{pending}")),
        BodyLine::strong(format!("lists: {listed}")),
    ];
    let approved = file.answer == Some(ServerAnswer::Approved);
    let mut required_lines = 0;
    if approved || deps.read_only {
        let lines = file.servers.iter().flat_map(server_lines);
        detail.extend(lines.map(BodyLine::strong));
    } else {
        detail.extend(question(root, file));
        required_lines = detail.len();
        detail.push(BodyLine::muted(WHEN_STARTED));
    }
    let pick = if approved {
        Pick::Answer(file.hash, ServerAnswer::Declined).option(DONT_START)
    } else {
        Pick::Answer(file.hash, ServerAnswer::Approved).option(START)
    };
    Row {
        entry: Entry::File(file.hash),
        label: format!(".mcp.json · {answer} · {listed}{pending}"),
        // The entry names the version of the file, so its picks already do.
        definition: Vec::new(),
        detail,
        required_lines,
        picks: vec![pick],
    }
}

#[cfg(test)]
mod tests;
