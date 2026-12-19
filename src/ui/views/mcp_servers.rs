//! How an MCP server is told in words: what it would run, where it is defined and how it stands.
//!
//! Both the Project Servers Prompt and the MCP tab of the Config Prompt draw a server from these
//! lines. A server's text comes from a repo file or from the server itself, so each part is cleaned
//! and kept on one line, and no value of `env` or `headers` is ever held to be drawn.

use crate::agent::types::{McpServerState, McpStatus};
use crate::config::mcp::ServerSource;
use crate::config::{ProjectServerSummary, ServerAnswer, ServerTarget};
use crate::ui::views::text::{escaped_line, one_line};

/// The lines that say what one server would run. All of it is repo text, so each part is cleaned
/// and kept on one line, and a word with a space or a quote is quoted so the words stay apart.
pub(crate) fn server_lines(server: &ProjectServerSummary) -> Vec<String> {
    let (what, sets) = match &server.target {
        ServerTarget::Command { command, args } => (
            std::iter::once(command)
                .chain(args)
                .map(|word| quoted(&escaped_line(word)))
                .collect::<Vec<_>>()
                .join(" "),
            "env",
        ),
        ServerTarget::Url(url) => (escaped_line(url), "headers"),
    };
    let names = |names: &[String]| {
        names
            .iter()
            .map(|name| escaped_line(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![format!("{}: {what}", escaped_line(server.name.as_str()))];
    if !server.variables.is_empty() {
        lines.push(format!("  reads: {}", names(&server.variables)));
    }
    if !server.entries.is_empty() {
        lines.push(format!("  sets {sets}: {}", names(&server.entries)));
    }
    lines
}

fn quoted(word: &str) -> String {
    if word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
        format!("{word:?}")
    } else {
        word.to_owned()
    }
}

/// The file a server is defined in.
pub(crate) fn source_name(source: ServerSource) -> &'static str {
    match source {
        ServerSource::MisoToml => "miso.toml",
        ServerSource::McpJson => ".mcp.json",
    }
}

/// `1 tool`, `3 tools`: `noun` with an `s` unless `count` is one.
pub(crate) fn counted(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// Where a server stands, in a few words and on one line. A failure reason is the server's text,
/// so it is cleaned here.
pub(crate) fn status_text(server: &McpServerState) -> String {
    match &server.status {
        McpStatus::Connecting => "connecting".to_owned(),
        McpStatus::Connected => format!("connected, {}", counted(server.tools.len(), "tool")),
        McpStatus::Disabled => "disabled".to_owned(),
        McpStatus::Failed(reason) => format!("failed: {}", one_line(reason)),
    }
}

/// The user's answer for the `.mcp.json` as it stands; `None` is no answer yet.
pub(crate) fn answer_text(answer: Option<ServerAnswer>) -> &'static str {
    match answer {
        None => "unanswered",
        Some(answer) => answer.as_str(),
    }
}
