//! Tool call inputs parsed once per card: the header's title and key
//! argument, and the payloads (skill, question) the card bodies read.

use super::render::{summarize_tool_input, truncate_to_display_width};
use crate::text::sanitize_terminal_text;
use miso_core::types::{ToolItem, ToolItemStatus, ToolKind};
use std::path::Path;

/// A tool card's header, rendered as `title(summary)`. Both parts are one
/// sanitized line of at most 80 columns, so model text can never add a line
/// to a header.
pub(super) struct ToolHeader {
    pub(super) title: String,
    pub(super) summary: Option<String>,
}

impl ToolHeader {
    /// The header for a tool that names a key argument, or `None` for a tool
    /// whose header is built elsewhere (shell, todo, skill, unknown tools).
    pub(super) fn from_tool(tool: &ToolItem) -> Option<Self> {
        let input: serde_json::Value = serde_json::from_str(tool.input()).unwrap_or_default();
        let field = |key: &str| input.get(key).and_then(|v| v.as_str()).and_then(one_line);
        let (title, key) = match (tool.kind(), tool.name.as_str()) {
            // Returns early: a plan's input holds the draft, so it is never the summary.
            (ToolKind::Other, "plan") => return Some(Self::plan(tool, field("action"))),
            (ToolKind::Read | ToolKind::Write | ToolKind::Edit, name) => {
                (name.to_string(), field("path"))
            }
            // The tool as saved logs name it before `subagent` replaced `spawn_agent`/`stop_agent`.
            (ToolKind::Other, "spawn_agent") => (
                start_title(&input, &field, "spawn_agent"),
                field("description"),
            ),
            (ToolKind::Other, "stop_agent") => ("stop_agent".into(), field("agent_id")),
            (ToolKind::Other, "subagent") => match input.get("action").and_then(|v| v.as_str()) {
                Some("start") => (
                    start_title(&input, &field, "subagent"),
                    field("description"),
                ),
                Some(action @ ("message" | "stop")) => (
                    "subagent".into(),
                    field("agent_id").map(|id| format!("{action} {id}")),
                ),
                _ => ("subagent".into(), None),
            },
            _ => return None,
        };
        Some(Self {
            title: one_line(&title).unwrap_or_else(|| tool.name.clone()),
            summary: key.or_else(|| summarize_tool_input(tool.input())),
        })
    }

    /// A plan call, named by its action and, once completed, by the draft's file name.
    fn plan(tool: &ToolItem, action: Option<String>) -> Self {
        // `start` and `update` are what saved logs call `write` and `edit`.
        let (title, names_draft) = match action.as_deref() {
            Some("write" | "start") => ("WritePlan", true),
            Some("edit" | "update") => ("UpdatePlan", true),
            Some("read") => ("ReadPlan", true),
            Some("enter") => ("EnterPlanMode", false),
            Some("request_approval") => ("RequestApproval", false),
            _ => ("plan", false),
        };
        // The result is the draft's path, followed by its text for `read`.
        let summary = tool
            .result()
            .filter(|_| names_draft && tool.status() == ToolItemStatus::Completed)
            .and_then(|result| result.output())
            .and_then(|output| file_name(output.text.lines().next()?));
        Self {
            title: title.into(),
            summary,
        }
    }

    /// The header of an answered question card: the first question's text.
    pub(super) fn question(payload: &QuestionPayload) -> Self {
        Self {
            title: "question".into(),
            summary: payload
                .request
                .questions
                .first()
                .and_then(|question| one_line(&question.question)),
        }
    }
}

/// The title of a call that starts a Subagent: the agent it names.
///
/// `general` (the tool's serde default) applies only to a parsed call that carries the required
/// `description` and `prompt`. Streaming, truncated or `{}` overflow-sentinel input is not a real
/// call (`{}` can never validate, so it is unambiguous) and keeps `fallback`, the tool name. A
/// present-but-blank `agent` fails validation and also keeps it.
fn start_title(
    input: &serde_json::Value,
    field: &impl Fn(&str) -> Option<String>,
    fallback: &str,
) -> String {
    match input.get("agent") {
        None if input.get("description").is_some() && input.get("prompt").is_some() => {
            "general".into()
        }
        None => fallback.into(),
        Some(_) => field("agent").unwrap_or_else(|| fallback.into()),
    }
}

/// The draft's file name in `path`, as one safe line.
pub(super) fn file_name(path: &str) -> Option<String> {
    one_line(&Path::new(path).file_name()?.to_string_lossy())
}

/// Model text reduced to one sanitized, whitespace-collapsed line of at most
/// 80 columns; `None` when nothing visible is left.
fn one_line(text: &str) -> Option<String> {
    let sanitized = sanitize_terminal_text(text);
    let line = sanitized.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| truncate_to_display_width(&line, 80))
}

/// A skill call's identifying fields, read preferentially from its output
/// payload (present once the load completes) and falling back to its input
/// arguments (present from the moment the call is made). Parsed once here
/// instead of probing `tool.input`/the output `Value` ad hoc at each field
/// lookup.
pub(super) struct SkillFields {
    pub(super) base_directory: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

impl SkillFields {
    pub(super) fn from_tool(tool: &ToolItem) -> Self {
        let input: serde_json::Value = serde_json::from_str(tool.input()).unwrap_or_default();
        let data = tool
            .result()
            .and_then(|r| r.output())
            .and_then(|o| o.data.as_deref());
        let field = |key| {
            data.and_then(|v| v.get(key))
                .or_else(|| input.get(key))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        Self {
            base_directory: field("base_directory"),
            name: field("name"),
            arguments: field("arguments"),
        }
    }
}

/// A question tool call's request and (once answered) result, parsed once
/// from `tool.input`/the output payload instead of at each field the
/// renderer needs.
pub(super) struct QuestionPayload {
    pub(super) request: miso_core::question::QuestionRequest,
    pub(super) batch: Option<miso_core::question::QuestionResult>,
}

impl QuestionPayload {
    pub(super) fn from_tool(tool: &ToolItem) -> Option<Self> {
        use miso_core::question::{QuestionRequest, QuestionResult};
        let request: QuestionRequest = serde_json::from_str(tool.input()).ok()?;
        request.validate_structure().ok()?;
        let result = tool.result();
        let batch = if tool.status() == ToolItemStatus::Completed {
            let data = result?.output()?.data.as_deref()?;
            Some(serde_json::from_value::<QuestionResult>(data.clone()).ok()?)
        } else {
            None
        };
        Some(Self { request, batch })
    }
}
