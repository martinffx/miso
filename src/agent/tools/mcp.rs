//! One MCP tool as a Miso tool, and the names those tools get.
//!
//! A server's tool list is untrusted: names, descriptions and results are cleaned, bounded and
//! mapped to Miso's types here. A call asks the verdict, then the Execution Gate, and only then
//! reaches the server, so nothing is sent before approval or after a denial.

use crate::agent::mcp_permissions::ServerName;
use crate::agent::shell_permissions::{McpVerdict, ShellPermissions};
use crate::config::McpProblem;
use crate::mcp::{BinaryKind, CallFailure, CallResult, ListedTool, McpConnection, McpContent};
use crate::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, McpApproval, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Longest tool name a Provider accepts.
const MAX_NAME_CHARS: usize = 64;
const HASH_CHARS: usize = 8;
/// Longest server description sent to the model, in bytes. The server wrote it, so it is bounded.
const MAX_DESCRIPTION_BYTES: usize = 2 * 1024;
/// Longest result kept, in bytes.
const MAX_RESULT_BYTES: usize = 100 * 1024;
/// Longest part of a server's or a user's tool name echoed in a title or a problem.
const MAX_ECHO_CHARS: usize = 64;

/// Calls the tools of one connected server. Implemented by the real connection and by test fakes.
#[async_trait::async_trait]
pub(crate) trait McpCaller: Send + Sync {
    /// Calls `tool` by the name the server uses. Gives up, telling the server, when the tool
    /// timeout passes or `cancel` fires.
    async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<CallResult, CallFailure>;
}

#[async_trait::async_trait]
impl McpCaller for McpConnection {
    async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<CallResult, CallFailure> {
        McpConnection::call(self, tool, arguments, cancel).await
    }
}

/// What the adapter needs from one connected server.
pub(crate) struct ServerTools<'a> {
    pub server: ServerName,
    /// The `tools` setting: when set, only these tools (by the server's names) are offered.
    pub only: Option<&'a [String]>,
    pub listed: &'a [ListedTool],
    pub caller: Arc<dyn McpCaller>,
}

/// The tools to register and what was wrong with the rest.
pub(crate) struct AdaptedTools {
    pub tools: Vec<McpTool>,
    pub problems: Vec<McpProblem>,
}

/// One tool of an MCP server, run as a Miso tool. Its name is `mcp__<server>__<tool>`; the
/// original name is kept for the call, the approval and the rules.
pub(crate) struct McpTool {
    definition: ToolDefinition,
    server: ServerName,
    tool: String,
    caller: Arc<dyn McpCaller>,
    permissions: ShellPermissions,
}

/// Turns the tools of `servers` into adapters. Names depend only on the order of `servers` and of
/// each server's `listed` tools, never on which server answered first.
pub(crate) fn adapt_tools(
    servers: &[ServerTools<'_>],
    permissions: &ShellPermissions,
) -> AdaptedTools {
    let mut adapted = AdaptedTools {
        tools: Vec::new(),
        problems: Vec::new(),
    };
    let mut taken = HashSet::new();
    for server in servers {
        let mut offered = HashSet::new();
        for name in missing(server) {
            adapted.problems.push(problem(
                &server.server,
                format!(
                    "does not have the tool `{}` that `tools` names",
                    shown(name)
                ),
            ));
        }
        for listed in server.listed {
            if !server.only.is_none_or(|only| only.contains(&listed.name)) {
                continue;
            }
            if listed.name == "*" {
                adapted.problems.push(problem(
                    &server.server,
                    "has a tool named `*`, which is not offered".into(),
                ));
                continue;
            }
            if !offered.insert(listed.name.as_str()) {
                adapted.problems.push(problem(
                    &server.server,
                    format!("lists the tool `{}` twice", shown(&listed.name)),
                ));
                continue;
            }
            let name = tool_name(&server.server, &listed.name, &taken);
            taken.insert(name.clone());
            adapted.tools.push(McpTool {
                definition: definition(name, &server.server, listed),
                server: server.server.clone(),
                tool: listed.name.clone(),
                caller: Arc::clone(&server.caller),
                permissions: permissions.clone(),
            });
        }
    }
    adapted
}

/// The names in the `tools` setting that the server does not list.
fn missing<'a>(server: &'a ServerTools<'_>) -> impl Iterator<Item = &'a String> {
    server
        .only
        .into_iter()
        .flatten()
        .filter(|name| !server.listed.iter().any(|listed| &listed.name == *name))
}

fn problem(server: &ServerName, reason: String) -> McpProblem {
    McpProblem {
        label: server.to_string(),
        reason,
    }
}

fn definition(name: String, server: &ServerName, listed: &ListedTool) -> ToolDefinition {
    let origin = format!("MCP tool of the server `{server}`.");
    let description = match listed
        .description
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        Some(text) => format!("{origin} {}", cut(text, MAX_DESCRIPTION_BYTES)),
        None => origin,
    };
    ToolDefinition {
        name,
        description,
        parameters: listed.input_schema.clone(),
        eligibility: if listed.read_only {
            ToolEligibility::AllModes
        } else {
            ToolEligibility::NonPlanModes
        },
        scope: ToolScope::AllSessions,
    }
}

/// `mcp__<server>__<tool>` with every character outside `[A-Za-z0-9_-]` turned into `_`. A name
/// that is too long or already taken ends in a short hash of the server and the original name.
fn tool_name(server: &ServerName, original: &str, taken: &HashSet<String>) -> String {
    let plain = format!("mcp__{server}__{}", clean(original));
    if plain.len() <= MAX_NAME_CHARS && !taken.contains(&plain) {
        return plain;
    }
    let keep = MAX_NAME_CHARS - HASH_CHARS - 1;
    let stem = &plain[..plain.len().min(keep)];
    // The hash can clash too; then it is taken again with a counter.
    (0u32..)
        .map(|attempt| format!("{stem}_{}", short_hash(server, original, attempt)))
        .find(|name| !taken.contains(name))
        .expect("an unbounded counter finds a free name")
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A tool name in a problem: server text, so cleaned and bounded.
fn shown(name: &str) -> String {
    clean(name).chars().take(MAX_ECHO_CHARS).collect()
}

fn short_hash(server: &ServerName, original: &str, attempt: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(server.as_str());
    hasher.update([0]);
    hasher.update(original);
    hasher.update([0]);
    hasher.update(attempt.to_be_bytes());
    hasher
        .finalize()
        .iter()
        .take(HASH_CHARS / 2)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `text` cut to at most `max` bytes at a character boundary.
fn cut(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[async_trait::async_trait]
impl Tool for McpTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let Value::Object(arguments) = arguments else {
            return Err(ToolError::failure(
                "invalid_arguments",
                "arguments must be an object",
            ));
        };
        let mut gate = GateRequest::new(Value::Object(arguments.clone()));
        if self.permissions.evaluate_mcp(&self.server, &self.tool) == McpVerdict::Prompt {
            gate.approval = Some(self.approval(&arguments));
        }
        context.permission(gate).await?;
        let cancel = context.cancellation.token();
        match self.caller.call(&self.tool, arguments, &cancel).await {
            Ok(result) => self.output(result),
            Err(failure) => Err(self.failure(failure)),
        }
    }
}

impl McpTool {
    /// The title and details are what a Client that does not know MCP draws.
    fn approval(&self, arguments: &Map<String, Value>) -> ApprovalRequest {
        let arguments = Value::Object(arguments.clone());
        ApprovalRequest {
            title: format!("Call MCP tool {}/{}", self.server, shown(&self.tool)),
            details: json!({
                "server": self.server.as_str(),
                "tool": self.tool,
                "arguments": arguments,
            }),
            subject: ApprovalSubject::Mcp(Box::new(McpApproval {
                server: self.server.clone(),
                tool: self.tool.clone(),
                arguments,
            })),
        }
    }

    fn output(&self, result: CallResult) -> Result<ToolOutput, ToolError> {
        let output = tool_output(&result);
        if result.is_error {
            let text = output.model_content();
            let text = if text.is_empty() {
                "the tool reported an error and gave no text".to_owned()
            } else {
                text
            };
            return Err(ToolError::failure("mcp_tool_error", text));
        }
        Ok(output)
    }

    fn failure(&self, failure: CallFailure) -> ToolError {
        match failure {
            CallFailure::Cancelled => ToolError::cancelled(),
            CallFailure::TimedOut => ToolError::failure(
                "mcp_timeout",
                format!("the MCP server `{}` did not answer in time", self.server),
            ),
            CallFailure::Unavailable => ToolError::failure(
                "mcp_unavailable",
                format!(
                    "the connection to the MCP server `{}` is gone; start a new Session to connect again",
                    self.server
                ),
            ),
            CallFailure::Rejected | CallFailure::BadAnswer => {
                ToolError::failure("mcp_tool_error", failure.to_string())
            }
        }
    }
}

/// Text blocks joined, with binary content as a placeholder. Structured data is used only when
/// there is no text block. Text is cut at 100 KiB with a note. Never empty.
fn tool_output(result: &CallResult) -> ToolOutput {
    let has_text = result
        .content
        .iter()
        .any(|block| matches!(block, McpContent::Text(_)));
    if !has_text && let Some(structured) = &result.structured {
        let mut text = structured.to_string();
        // A result too large to keep whole becomes cut text, so the cut is on a boundary.
        if text.len() > MAX_RESULT_BYTES {
            return ToolOutput::from(cut_with_note(&mut text));
        }
        return ToolOutput {
            data: Some(Box::new(structured.clone())),
            ..ToolOutput::default()
        };
    }
    let mut text = result
        .content
        .iter()
        .map(block_text)
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        text = "(the tool returned no content)".into();
    }
    ToolOutput::from(cut_with_note(&mut text))
}

fn cut_with_note(text: &mut String) -> String {
    if text.len() <= MAX_RESULT_BYTES {
        return std::mem::take(text);
    }
    let kept = cut(text, MAX_RESULT_BYTES).len();
    text.truncate(kept);
    text.push_str("\n[output cut at 100 KiB]");
    std::mem::take(text)
}

fn block_text(block: &McpContent) -> String {
    match block {
        McpContent::Text(text) => text.clone(),
        McpContent::Binary { kind, mime_type } => {
            let kind = match kind {
                BinaryKind::Image => "image",
                BinaryKind::Audio => "audio",
                BinaryKind::Resource => "binary resource",
            };
            match mime_type {
                Some(mime) => format!(
                    "[{kind} not shown: {}]",
                    mime.chars().filter(|c| !c.is_control()).collect::<String>()
                ),
                None => format!("[{kind} not shown]"),
            }
        }
    }
}

#[cfg(test)]
mod tests;
