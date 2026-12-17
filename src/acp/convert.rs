//! Maps single Miso values to ACP values: no IO, no state.

use agent_client_protocol::v1::schema::{
    Cost, Diff, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, ToolCall, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolKind as AcpKind, UsageUpdate,
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::agent::shell::ShellOutputChunk;
use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::{SessionUsage, ToolItem, ToolItemStatus, ToolKind};
use crate::tool::context::ToolProgress;

/// The longest title, in characters.
const TITLE_CHARS: usize = 80;

/// A tool item as an ACP tool call, with Miso's item id as its id. `root` makes the paths of
/// `edit` and `write` absolute, as the tools resolve them; `progress` is the live output of a
/// running call. A call whose arguments are not parsed yet keeps its tool name as its title and
/// has no diff.
pub(super) fn tool_call(tool: &ToolItem, root: &Path, progress: Option<&ToolProgress>) -> ToolCall {
    let arguments = tool.canonical_arguments();
    let status = status(tool.status());
    let mut call = ToolCall::new(tool.id().to_string(), title(tool, arguments))
        .kind(kind(tool.kind()))
        .status(status);
    let output = output_text(tool, progress);
    match (
        tool.kind(),
        arguments.and_then(|a| file_change(tool.kind(), a, root)),
    ) {
        (ToolKind::Edit | ToolKind::Write, Some((path, diff))) => {
            call = call.locations(vec![ToolCallLocation::new(path)]);
            call.content.push(ToolCallContent::Diff(diff));
            // The diff is the change asked for; a call that ended unapplied says why.
            if status == ToolCallStatus::Failed {
                call.content.extend(output.map(ToolCallContent::from));
            }
        }
        (ToolKind::Todo, _) => {}
        _ => call.content.extend(output.map(ToolCallContent::from)),
    }
    if tool.kind() == ToolKind::Shell {
        call = call.raw_input(arguments.cloned());
    }
    call
}

/// The checklist as a plan. Miso's todos carry no priority.
pub(super) fn plan<'a>(todos: impl IntoIterator<Item = &'a TodoItem>) -> Plan {
    Plan::new(
        todos
            .into_iter()
            .map(|todo| {
                let status = match todo.status {
                    TodoStatus::Todo => PlanEntryStatus::Pending,
                    TodoStatus::InProgress => PlanEntryStatus::InProgress,
                    TodoStatus::Done => PlanEntryStatus::Completed,
                };
                PlanEntry::new(todo.content.clone(), PlanEntryPriority::Medium, status)
            })
            .collect(),
    )
}

/// The last call's context fill and the running cost in USD; `None` until a call reports its
/// window. A cost that is only partly known is sent as far as it is known, and omitted at zero.
pub(super) fn usage(usage: &SessionUsage) -> Option<UsageUpdate> {
    let fill = usage.last_call?;
    let size = fill.window.filter(|window| *window > 0)?;
    let cost = (usage.cost.0 > 0 || !usage.cost_incomplete)
        .then(|| Cost::new(usage.cost.0 as f64 / 1_000_000.0, "USD"));
    Some(UsageUpdate::new(fill.used, size).cost(cost))
}

fn kind(kind: ToolKind) -> AcpKind {
    match kind {
        ToolKind::Read => AcpKind::Read,
        ToolKind::Write | ToolKind::Edit => AcpKind::Edit,
        ToolKind::Shell => AcpKind::Execute,
        ToolKind::Todo | ToolKind::Skill | ToolKind::Question | ToolKind::Other => AcpKind::Other,
    }
}

/// A call waiting for approval, or approved and not yet running, is pending.
fn status(status: ToolItemStatus) -> ToolCallStatus {
    match status {
        ToolItemStatus::Pending | ToolItemStatus::AwaitingApproval | ToolItemStatus::Approved => {
            ToolCallStatus::Pending
        }
        ToolItemStatus::Running => ToolCallStatus::InProgress,
        ToolItemStatus::Completed => ToolCallStatus::Completed,
        ToolItemStatus::Failed
        | ToolItemStatus::Denied
        | ToolItemStatus::Cancelled
        | ToolItemStatus::Interrupted => ToolCallStatus::Failed,
    }
}

/// Read from the canonical arguments, never from the raw input text, which may be unfinished or
/// parse differently.
fn title(tool: &ToolItem, arguments: Option<&Value>) -> String {
    let argument = |key: &str| {
        arguments
            .and_then(|arguments| arguments.get(key))
            .and_then(Value::as_str)
            .and_then(|text| one_line(text, TITLE_CHARS))
    };
    match tool.kind() {
        ToolKind::Read | ToolKind::Write | ToolKind::Edit => match argument("path") {
            Some(path) => format!("{} {path}", tool.name()),
            None => tool.name().to_string(),
        },
        ToolKind::Shell => argument("command").unwrap_or_else(|| tool.name().to_string()),
        ToolKind::Todo | ToolKind::Skill | ToolKind::Question | ToolKind::Other => {
            tool.name().to_string()
        }
    }
}

/// `text` collapsed to one line of at most `max` characters; `None` when blank.
pub(super) fn one_line(text: &str, max: usize) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= max {
        return Some(line);
    }
    let mut cut: String = line.chars().take(max - 1).collect();
    cut.push('…');
    Some(cut)
}

/// What a running call has shown so far, from its live progress; a settled call's result as Miso
/// shows it, truncation notes included. `None` when there is nothing to show.
fn output_text(tool: &ToolItem, progress: Option<&ToolProgress>) -> Option<String> {
    let text = if tool.status() == ToolItemStatus::Running {
        progress.map(live_text)
    } else {
        tool.model_output()
    };
    text.filter(|text| !text.is_empty())
}

/// A shell call's capped chunks in arrival order, as its progress carries them; any other tool's
/// progress text. When the stream changes mid-line the line is ended, so one stream's text never
/// continues the other's.
fn live_text(progress: &ToolProgress) -> String {
    let chunks = progress
        .data
        .as_deref()
        .and_then(|data| data.get("chunks"))
        .and_then(|chunks| Vec::<ShellOutputChunk>::deserialize(chunks).ok());
    let Some(chunks) = chunks else {
        return progress.text.clone();
    };
    let mut text = String::new();
    let mut previous: Option<&ShellOutputChunk> = None;
    for chunk in &chunks {
        if previous.is_some_and(|previous| {
            std::mem::discriminant(previous) != std::mem::discriminant(chunk)
        }) && !text.is_empty()
            && !text.ends_with('\n')
        {
            text.push('\n');
        }
        let (ShellOutputChunk::Stdout(chunk_text) | ShellOutputChunk::Stderr(chunk_text)) = chunk;
        text.push_str(chunk_text);
        previous = Some(chunk);
    }
    text
}

/// The arguments of `edit` and `write`, whose canonical form keeps the path as the model wrote it.
#[derive(Deserialize)]
struct FileArguments {
    path: String,
    old_string: Option<String>,
    new_string: Option<String>,
    content: Option<String>,
}

/// The absolute path and the diff an `edit` or `write` call asks for: an edit from its old and
/// new strings, a write with no old text. `None` for other tools and for arguments that do not
/// name a file and its change.
fn file_change(kind: ToolKind, arguments: &Value, root: &Path) -> Option<(PathBuf, Diff)> {
    let arguments = FileArguments::deserialize(arguments).ok()?;
    if arguments.path.trim().is_empty() {
        return None;
    }
    let path = root.join(&arguments.path);
    let diff = match kind {
        ToolKind::Edit => {
            Diff::new(path.clone(), arguments.new_string?).old_text(arguments.old_string?)
        }
        ToolKind::Write => Diff::new(path.clone(), arguments.content?),
        _ => return None,
    };
    Some((path, diff))
}

#[cfg(test)]
mod tests;
