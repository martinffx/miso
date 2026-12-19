//! A Workspace Root's `.mcp.json`: the Project Servers it defines, and what to show the user
//! before they may start.
//!
//! The file is read once; its hash and its parse come from those same bytes. Only an approved,
//! unchanged file adds servers. Every problem has a fixed reason that quotes nothing of the file.

use super::mcp::{
    McpConfig, McpProblem, McpServer, McpTransport, ServerSource, Template, parse_server,
};
use super::project_servers::{
    FileHash, ProjectServerDecisions, ProjectServerStanding, ServerAnswer,
};
use super::trust::TrustStanding;
use crate::agent::mcp_permissions::ServerName;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

const FILE_NAME: &str = ".mcp.json";
const MAX_BYTES: usize = 1024 * 1024;

/// The servers a root starts with, and what the user is to be asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectServers {
    /// The servers of `miso.toml`, with those of an approved `.mcp.json`.
    pub mcp: McpConfig,
    /// Set for every root that is not Blocked and whose file has an entry that parses, with the
    /// answer saved for this version of the file.
    pub summary: Option<ProjectServersSummary>,
}

/// What the user sees before approving a file: its hash and, per server, where it would go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectServersSummary {
    pub hash: FileHash,
    /// The answer saved for exactly this version of the file; none means Miso has to ask.
    #[serde(default)]
    pub answer: Option<ServerAnswer>,
    pub servers: Vec<ProjectServerSummary>,
}

/// One server as written. Nothing is expanded and no value of `env` or `headers` is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectServerSummary {
    pub name: ServerName,
    pub target: ServerTarget,
    /// Every `${VAR}` the server reads, sorted.
    pub variables: Vec<String>,
    /// The names of the `env` or `headers` entries it sets, as written.
    pub entries: Vec<String>,
}

/// A command or URL as written. It may hold a secret, so `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerTarget {
    Command { command: String, args: Vec<String> },
    Url(String),
}

impl std::fmt::Debug for ServerTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ServerTarget(..)")
    }
}

/// The servers `root` starts with: those of `miso`, and those of its `.mcp.json` when the standing
/// is approved. A repo name that `miso` mentions, even with a bad entry, stays with `miso`.
pub fn load(
    root: &Path,
    trust: &TrustStanding,
    decisions: &ProjectServerDecisions,
    miso: &McpConfig,
) -> ProjectServers {
    let mut out = ProjectServers {
        mcp: miso.clone(),
        summary: None,
    };
    let file = crate::skills::read_bounded_regular_file(&root.join(FILE_NAME), MAX_BYTES, false);
    let text = match file {
        Ok(text) => text,
        Err(error) if error.code == "not_found" => return out,
        Err(_) => {
            // No bytes, so no hash: only the root's trust can say whether to report it.
            let standing = ProjectServerStanding::of(trust, None, &FileHash::of(b""));
            if standing != ProjectServerStanding::Blocked {
                out.mcp.problems.push(McpProblem::new(
                    FILE_NAME,
                    "is a symlink, not a regular file, too large or not readable, so it is not used",
                ));
            }
            return out;
        }
    };
    let hash = FileHash::of(text.as_bytes());
    let saved = trust.key().and_then(|key| decisions.get(key));
    let standing = ProjectServerStanding::of(trust, saved, &hash);
    let answer = match standing {
        ProjectServerStanding::Blocked => return out,
        ProjectServerStanding::Ask => None,
        ProjectServerStanding::Approved => Some(ServerAnswer::Approved),
        ProjectServerStanding::Declined => Some(ServerAnswer::Declined),
    };
    let (servers, problems) = parse_file(&text);
    // A declined file is reported by its summary alone, as before.
    if answer != Some(ServerAnswer::Declined) {
        out.mcp.problems.extend(problems);
    }
    if !servers.is_empty() {
        // Every entry that parses, so an approval never covers a server the prompt did not list.
        out.summary = Some(ProjectServersSummary {
            hash,
            answer,
            servers: servers.iter().map(summarize).collect(),
        });
    }
    if answer == Some(ServerAnswer::Approved) {
        for server in servers {
            let name = server.name.as_str();
            let taken = miso.servers.iter().any(|s| s.name.as_str() == name)
                || miso.problems.iter().any(|p| p.label == name);
            if taken {
                let reason = "is defined in `miso.toml`, which wins";
                out.mcp.problems.push(McpProblem::new(name, reason));
            } else {
                out.mcp.servers.push(server);
            }
        }
        out.mcp
            .servers
            .sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    }
    out
}

fn parse_file(text: &str) -> (Vec<McpServer>, Vec<McpProblem>) {
    let mut servers = Vec::new();
    let mut problems = Vec::new();
    if text.is_empty() {
        return (servers, problems);
    }
    let file_problem = |reason: &str| vec![McpProblem::new(FILE_NAME, reason)];
    let Ok(json) = serde_json::from_str::<serde_json::Value>(text) else {
        return (
            servers,
            file_problem("is not valid JSON, so it is not used"),
        );
    };
    let Some(file) = json.as_object() else {
        return (
            servers,
            file_problem("must be a JSON object, so it is not used"),
        );
    };
    let Some(entries) = file.get("mcpServers") else {
        return (servers, problems);
    };
    let Some(entries) = entries.as_object() else {
        return (
            servers,
            file_problem("has an `mcpServers` that is not an object"),
        );
    };
    // By name: whether `serde_json` keeps the file's order depends on the features of the build.
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_by_key(|(name, _)| *name);
    for (name, entry) in entries {
        match parse_entry(name, entry) {
            Ok(server) => servers.push(server),
            Err(reason) => problems.push(McpProblem::new(name, reason)),
        }
    }
    (servers, problems)
}

/// One entry, through the parser `miso.toml` uses. `type` is checked here; keys only `miso.toml`
/// has are unknown to a repo.
fn parse_entry(name: &str, entry: &serde_json::Value) -> Result<McpServer, String> {
    // Rejects JSON `null` and a number TOML cannot hold.
    let mut entry =
        toml::Value::try_from(entry).map_err(|_| "has a value that is not supported")?;
    if let Some(table) = entry.as_table_mut() {
        match table.remove("type") {
            None => {}
            Some(toml::Value::String(kind)) => match kind.as_str() {
                "sse" => return Err("uses `sse`, which is not supported".into()),
                "stdio" if table.contains_key("url") => {
                    return Err("has `type` stdio and a `url`".into());
                }
                "http" if table.contains_key("command") => {
                    return Err("has `type` http and a `command`".into());
                }
                "stdio" | "http" => {}
                _ => return Err("has a `type` that is not stdio or http".into()),
            },
            Some(_) => return Err("has a `type` that is not a string".into()),
        }
    }
    parse_server(name, &entry, &[], ServerSource::McpJson)
}

pub(crate) fn summarize(server: &McpServer) -> ProjectServerSummary {
    let (target, own, entries) = match &server.transport {
        McpTransport::Stdio { command, args, env } => (
            ServerTarget::Command {
                command: command.written(),
                args: args.iter().map(Template::written).collect(),
            },
            command
                .variables()
                .chain(args.iter().flat_map(Template::variables))
                .collect::<Vec<_>>(),
            env,
        ),
        McpTransport::Http { url, headers } => (
            ServerTarget::Url(url.written()),
            url.variables().collect(),
            headers,
        ),
    };
    let variables: BTreeSet<&str> = own
        .into_iter()
        .chain(
            entries
                .iter()
                .flat_map(|(name, value)| name.variables().chain(value.variables())),
        )
        .collect();
    ProjectServerSummary {
        name: server.name.clone(),
        target,
        variables: variables.into_iter().map(str::to_owned).collect(),
        entries: entries.iter().map(|(name, _)| name.written()).collect(),
    }
}
