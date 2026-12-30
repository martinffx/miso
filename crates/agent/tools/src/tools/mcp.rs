//! One MCP tool as a Miso tool, and the names those tools get.
//!
//! A server's tool list is untrusted: names, descriptions and results are cleaned, bounded and
//! mapped to Miso's types here. A call asks the verdict, then the Execution Gate, and only then
//! reaches the server, so nothing is sent before approval or after a denial.

use crate::mcp::{BinaryKind, CallFailure, CallResult, ListedTool, McpContent};
use crate::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, McpApproval, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use miso_core::config::{MAX_ECHO_CHARS, McpProblem};
use miso_core::mcp_permissions::ServerName;
use miso_core::shell_permissions::{McpVerdict, ShellPermissions};
use miso_core::tool::protocol::ToolAttribution;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Longest tool name a Provider accepts.
const MAX_NAME_CHARS: usize = 64;
const HASH_CHARS: usize = 8;
/// Most tools of one server that are offered.
const MAX_SERVER_TOOLS: usize = 512;
/// Largest input schema offered, serialised, in bytes.
const MAX_SCHEMA_BYTES: usize = 64 * 1024;
/// Keywords that make a schema a choice or a reference.
const CHOICE_KEYWORDS: [&str; 6] = ["anyOf", "oneOf", "allOf", "enum", "not", "$ref"];
/// Longest result kept, in bytes.
const MAX_RESULT_BYTES: usize = 100 * 1024;
/// Calls the tools of one connected server. Implemented by the root's handle on its connection
/// and by test fakes.
#[async_trait::async_trait]
pub trait McpCaller: Send + Sync {
    /// Calls `tool` by the name the server uses. Gives up, telling the server, when the tool
    /// timeout passes or `cancel` fires.
    async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<CallResult, CallFailure>;
}

/// What the adapter needs from one connected server.
pub struct ServerTools<'a> {
    pub server: ServerName,
    /// The `tools` setting: when set, only these tools (by the server's names) are offered.
    pub only: Option<&'a [String]>,
    pub listed: &'a [ListedTool],
    pub caller: Arc<dyn McpCaller>,
}

/// The tools to register and what was wrong with the rest.
pub struct AdaptedTools {
    pub tools: Vec<McpTool>,
    pub problems: Vec<McpProblem>,
}

/// One tool of an MCP server, run as a Miso tool. Its name is `mcp__<server>__<tool>`; the
/// original name is kept for the call, the approval and the rules.
pub struct McpTool {
    definition: ToolDefinition,
    server: ServerName,
    tool: String,
    caller: Arc<dyn McpCaller>,
    permissions: ShellPermissions,
}

impl McpTool {
    pub fn server(&self) -> &ServerName {
        &self.server
    }

    /// The name the server gave the tool.
    pub fn own_name(&self) -> &str {
        &self.tool
    }
}

/// Turns the tools of `servers` into adapters. Names depend only on the order of `servers` and of
/// each server's `listed` tools, never on which server answered first.
pub fn adapt_tools(servers: &[ServerTools<'_>], permissions: &ShellPermissions) -> AdaptedTools {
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
        let wanted: Vec<_> = server
            .listed
            .iter()
            .filter(|listed| server.only.is_none_or(|only| only.contains(&listed.name)))
            .collect();
        if wanted.len() > MAX_SERVER_TOOLS {
            adapted.problems.push(problem(
                &server.server,
                format!(
                    "offers {} tools; only the first {MAX_SERVER_TOOLS} are offered. Name the ones you need in `tools`",
                    wanted.len()
                ),
            ));
        }
        for listed in wanted.into_iter().take(MAX_SERVER_TOOLS) {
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
            let parameters = match offered_schema(listed) {
                Ok(parameters) => parameters,
                Err(reason) => {
                    adapted.problems.push(problem(&server.server, reason));
                    continue;
                }
            };
            let name = tool_name(&server.server, &listed.name, &taken);
            taken.insert(name.clone());
            adapted.tools.push(McpTool {
                definition: definition(name, &server.server, listed, parameters),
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

fn definition(
    name: String,
    server: &ServerName,
    listed: &ListedTool,
    parameters: Value,
) -> ToolDefinition {
    let origin = format!("MCP tool of the server `{server}`.");
    let description = match listed
        .description
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        Some(text) => format!("{origin} {text}"),
        None => origin,
    };
    ToolDefinition {
        name,
        description,
        parameters,
        eligibility: if listed.read_only {
            ToolEligibility::AllModes
        } else {
            ToolEligibility::NonPlanModes
        },
        scope: ToolScope::AllSessions,
    }
}

/// The input schema to offer for `listed`, or why the tool is not offered. Providers refuse a whole
/// request over one schema they cannot take, so a schema they cannot take is repaired or dropped
/// here, and the registry validates the repaired one that the model is sent.
fn offered_schema(listed: &ListedTool) -> Result<Value, String> {
    let shown = shown(&listed.name);
    if listed.input_schema.to_string().len() > MAX_SCHEMA_BYTES {
        return Err(format!(
            "the tool `{shown}` has an input schema larger than 64 KiB, so it is not offered"
        ));
    }
    let mut schema = listed.input_schema.clone();
    let not_an_object = || {
        format!(
            "the tool `{shown}` has an input schema that is not for an object, so it is not offered"
        )
    };
    let Value::Object(root) = &mut schema else {
        return Err(not_an_object());
    };
    match root.get("type") {
        None => {
            root.insert("type".into(), "object".into());
        }
        Some(Value::String(kind)) if kind == "object" => {}
        Some(Value::Array(kinds)) if kinds.iter().any(|kind| kind == "object") => {
            root.insert("type".into(), "object".into());
        }
        Some(_) => return Err(not_an_object()),
    }
    if root.get("properties").is_none_or(Value::is_null) {
        root.insert("properties".into(), Value::Object(Map::new()));
    }
    if CHOICE_KEYWORDS
        .iter()
        .any(|keyword| root.contains_key(*keyword))
    {
        if matches!(root.get("properties"), Some(Value::Object(map)) if map.is_empty()) {
            return Err(format!(
                "the tool `{shown}` has an input schema that is a choice or a reference at its root, which Providers refuse, so it is not offered"
            ));
        }
        // The server still checks these rules; the model is not told them.
        for keyword in CHOICE_KEYWORDS {
            root.remove(keyword);
        }
        // It only has meaning next to the rules that were removed.
        root.remove("unevaluatedProperties");
    }
    fill_items(&mut schema);
    Ok(schema)
}

/// Gives an array schema without `items` an empty one, which some Providers require. It visits the
/// common keywords only, not `if`, `then`, `else` or `contains`. It looks only where a schema can
/// be, never into a default, a constant, an enum or an example. Its depth is that of the parsed
/// JSON.
fn fill_items(schema: &mut Value) {
    let Value::Object(map) = schema else {
        return;
    };
    let is_array = match map.get("type") {
        Some(Value::String(kind)) => kind == "array",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind == "array"),
        _ => false,
    };
    // A list of schemas is the old tuple form, which Providers refuse.
    if (is_array && !map.contains_key("items")) || map.get("items").is_some_and(Value::is_array) {
        map.insert("items".into(), Value::Object(Map::new()));
    }
    for keyword in ["properties", "patternProperties", "$defs", "definitions"] {
        if let Some(Value::Object(named)) = map.get_mut(keyword) {
            named.values_mut().for_each(fill_items);
        }
    }
    for keyword in ["items", "additionalProperties", "not"] {
        if let Some(inner) = map.get_mut(keyword) {
            fill_items(inner);
        }
    }
    for keyword in ["anyOf", "oneOf", "allOf", "prefixItems"] {
        if let Some(Value::Array(members)) = map.get_mut(keyword) {
            members.iter_mut().for_each(fill_items);
        }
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

#[async_trait::async_trait]
impl Tool for McpTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn attribution(&self) -> ToolAttribution<'_> {
        let server = self.server.as_str();
        // The registered name includes the hash that distinguishes clashing tools.
        let tool = self
            .definition
            .name
            .strip_prefix(&format!("mcp__{server}__"))
            .expect("tool_name keeps the server prefix");
        ToolAttribution::Mcp {
            server,
            tool: tool.to_owned(),
        }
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
        let cancel = context.cancellation().token();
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
                    "the MCP server `{}` gave no usable answer, and the call may still have run; if its next call fails too, the user can reconnect or enable the server in `/mcp`, but a Subagent that is already running does not get it back",
                    self.server
                ),
            ),
            CallFailure::Rejected(ref message) if !message.trim().is_empty() => ToolError::failure(
                "mcp_tool_error",
                cut_with_note(format!("{failure}: {message}")),
            ),
            CallFailure::Rejected(_)
            | CallFailure::BadAnswer
            | CallFailure::HttpStatus(_)
            | CallFailure::Redirected => ToolError::failure("mcp_tool_error", failure.to_string()),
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
        return ToolOutput::from(cut_with_note(structured.to_string()));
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
    ToolOutput::from(cut_with_note(text))
}

fn cut_with_note(mut text: String) -> String {
    if text.len() <= MAX_RESULT_BYTES {
        return text;
    }
    text.truncate(text.floor_char_boundary(MAX_RESULT_BYTES));
    text.push_str("\n[output cut at 100 KiB]");
    text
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

#[cfg(test)]
#[test]
fn attribution_preserves_the_server_of_identically_named_tools() {
    struct UnusedCaller;
    #[async_trait::async_trait]
    impl McpCaller for UnusedCaller {
        async fn call(
            &self,
            _: &str,
            _: Map<String, Value>,
            _: &CancellationToken,
        ) -> Result<CallResult, CallFailure> {
            unreachable!()
        }
    }
    let listed = [ListedTool {
        name: "search".into(),
        description: None,
        input_schema: json!({"type": "object"}),
        read_only: false,
    }];
    let servers = ["docs", "wiki"].map(|name| ServerTools {
        server: name.to_owned().try_into().unwrap(),
        only: None,
        listed: &listed,
        caller: Arc::new(UnusedCaller),
    });
    let mut registry = crate::ToolRegistry::default();
    for tool in adapt_tools(&servers, &ShellPermissions::prompt_always()).tools {
        registry.register(Arc::new(tool)).unwrap();
    }
    let names = registry
        .eligible_tools("code")
        .map(|tool| tool.attribution())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["docs", "wiki"].map(|server| ToolAttribution::Mcp {
            server,
            tool: "search".into()
        })
    );
}
