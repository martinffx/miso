//! Maps single Miso values to ACP values: no IO, no state.

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{
    AvailableCommand, AvailableCommandInput, AvailableCommandsUpdate, ContentBlock, Cost, Diff,
    Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, ToolCall, ToolCallContent,
    ToolCallLocation, ToolCallStatus, ToolKind as AcpKind, UnstructuredCommandInput, UsageUpdate,
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use url::Url;

use super::error::invalid_params;

mod approval;
mod options;
mod question;
mod subagent;
mod text;
mod trust;

pub(in crate::acp) use approval::{approval_decision, approval_request};
pub(in crate::acp) use options::{
    Models, Offer, Toggles, config_options, option_action, toggles_notice,
};
pub(in crate::acp) use question::{question_form, question_reply};
pub(in crate::acp) use subagent::{Work, subagent_update};
use text::{escaped, fenced};
pub(in crate::acp) use trust::{trust_answer, trust_form};

use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::{is_agent_reference, normalize_path};
use crate::agent::shell::ShellOutputChunk;
use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::{SessionUsage, ToolItem, ToolItemStatus, ToolKind};
use crate::command::registry::{RecognizedSlash, SlashCommandId, lookup, recognize};
use crate::skills::{Skill, SkillCatalog};
use crate::tool::context::ToolProgress;

/// The longest title, in characters.
const TITLE_CHARS: usize = 80;

/// A tool item as an ACP tool call, with Miso's item id as its id. `root` makes the paths of
/// `read`, `edit` and `write` absolute, as the tools resolve them; `progress` is the live output
/// of a running call. A call whose arguments are not parsed yet keeps its tool name as its title
/// and has no diff or location.
pub(super) fn tool_call(tool: &ToolItem, root: &Path, progress: Option<&ToolProgress>) -> ToolCall {
    let arguments = tool.canonical_arguments();
    let status = status(tool.status());
    let mut call = ToolCall::new(tool.id().to_string(), title(tool, arguments))
        .kind(kind(tool.kind()))
        .status(status);
    if tool.kind() == ToolKind::Read {
        call = call.locations(
            arguments
                .and_then(|a| read_location(a, root))
                .into_iter()
                .collect::<Vec<_>>(),
        );
    }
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
                call.content
                    .extend(output.map(|text| ToolCallContent::from(fenced(&text))));
            }
        }
        (ToolKind::Todo, _) => {}
        _ => call
            .content
            .extend(output.map(|text| ToolCallContent::from(fenced(&text)))),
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
            .and_then(|text| one_line(&escaped(text), TITLE_CHARS))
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

/// The arguments of `read` that say where it starts.
#[derive(Deserialize)]
struct ReadStart {
    path: String,
    offset: Option<u64>,
}

/// The file a `read` call reads and the line it starts from, which an editor that follows the
/// agent opens. `None` for arguments that do not name a file.
fn read_location(arguments: &Value, root: &Path) -> Option<ToolCallLocation> {
    let start = ReadStart::deserialize(arguments).ok()?;
    if start.path.trim().is_empty() {
        return None;
    }
    let line = start.offset.and_then(|line| u32::try_from(line).ok());
    Some(ToolCallLocation::new(root.join(start.path)).line(line))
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

/// The characters that end an unquoted `@path`, as the Agent reads one.
const REFERENCE_ENDS: &[char] = &[',', ';', ':', '!', '?', ')', ']', '}'];

/// What a prompt's blocks say, as the text miso submits. Text passes through as written, with no
/// separator added: an editor that splits a sentence around a mention puts the spaces in the text.
/// A link to a file inside the Workspace Root becomes an `@path` File Reference, set apart from
/// the words around it so that the Agent finds it; any other link becomes its URI. `file` says
/// how a file link resolves: the workspace-relative path of an absolute path that names a file
/// inside the root, else `None`. A path that `agents` would read as an agent mention is written
/// `./path`, which the Agent takes as the file. Other blocks are refused, as is text the Agent would run as a
/// built-in, which is never submitted.
pub(super) fn prompt_text(
    blocks: &[ContentBlock],
    file: &dyn Fn(&Path) -> Option<PathBuf>,
    agents: &AgentCatalog,
) -> Result<String, Error> {
    let mut text = String::new();
    // Whether the text ends in a reference, which a following word would run into.
    let mut open = false;
    for block in blocks {
        match block {
            ContentBlock::Text(next) => {
                let runs_on = next
                    .text
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_whitespace() && !REFERENCE_ENDS.contains(&c));
                if open && runs_on {
                    text.push(' ');
                }
                text.push_str(&next.text);
                if !next.text.is_empty() {
                    open = false;
                }
            }
            ContentBlock::ResourceLink(link) => match reference(&link.uri, file, agents) {
                Some(reference) => {
                    if text
                        .chars()
                        .next_back()
                        .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | '[' | '{'))
                    {
                        text.push(' ');
                    }
                    text.push_str(&reference);
                    open = true;
                }
                None => {
                    if open {
                        text.push(' ');
                    }
                    let uri = defused(&link.uri, text.chars().next_back());
                    text.push_str(&uri);
                    open = false;
                }
            },
            other => return Err(unsupported(other)),
        }
    }
    // The Agent reads the whole text, whichever blocks made it.
    refuse_builtin(&text)?;
    Ok(text)
}

/// `uri` as a File Reference, when `file` finds a file inside the Workspace Root for it. A name
/// the Agent cannot read back is not a reference. A line range stays beside the reference as
/// text, since a reference names a whole file; a query makes it a plain URI.
fn reference(
    uri: &str,
    file: &dyn Fn(&Path) -> Option<PathBuf>,
    agents: &AgentCatalog,
) -> Option<String> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.query().is_some() {
        return None;
    }
    let relative = file(&url.to_file_path().ok()?)?;
    let path = relative.to_str()?;
    if normalize_path(path).as_deref() != Ok(path) {
        return None;
    }
    let written = if is_agent_reference(path, Some(agents)) {
        format!("./{path}")
    } else {
        path.to_owned()
    };
    let quoted = written
        .chars()
        .any(|c| c.is_whitespace() || REFERENCE_ENDS.contains(&c));
    let token = if quoted {
        format!("@\"{written}\"")
    } else {
        format!("@{written}")
    };
    Some(match url.fragment() {
        Some(range) => format!("{token} (#{})", defused(range, Some('#'))),
        None => token,
    })
}

/// `text` with each `@` that the Agent would read as the start of a File Reference written `%40`,
/// so that only the links turned into references are read as references. `before` is the
/// character that comes before `text`. An `@` inside a word, as in `user@host`, stays.
fn defused(text: &str, mut before: Option<char>) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let starts = before.is_none_or(|b| b.is_whitespace() || matches!(b, '(' | '[' | '{'));
        if c == '@' && starts {
            out.push_str("%40");
        } else {
            out.push(c);
        }
        before = Some(c);
    }
    out
}

fn unsupported(block: &ContentBlock) -> Error {
    let kind = match block {
        ContentBlock::Image(_) => "image",
        ContentBlock::Audio(_) => "audio",
        ContentBlock::Resource(_) => "embedded resource",
        _ => "unknown",
    };
    invalid_params(format!(
        "{kind} content is not supported: send text and links"
    ))
}

/// Refuses `text` when it is a built-in command: the Client-only ones run in the miso TUI, and
/// `/clear` would move the thread's connection to another Session under the same ACP id.
fn refuse_builtin(text: &str) -> Result<(), Error> {
    let message = match recognize(text) {
        RecognizedSlash::Text | RecognizedSlash::Unknown(_) => return Ok(()),
        RecognizedSlash::Empty => {
            "a bare / is not a command: built-ins are not available in the editor, run them in the miso TUI".into()
        }
        RecognizedSlash::Command(resolved) if resolved.command.id == SlashCommandId::Clear => {
            "/clear is not available in the editor: start a new thread instead".into()
        }
        RecognizedSlash::Command(resolved) => format!(
            "/{} is a built-in and is not available in the editor: run it in the miso TUI",
            resolved.command.name
        ),
    };
    Err(invalid_params(message))
}

/// The Skills a user may invoke, as commands named without the slash. A Skill that shares a name
/// with a built-in is not offered: typed, the built-in wins. `None` when there is nothing to offer.
pub(super) fn skill_commands(skills: &SkillCatalog) -> Option<AvailableCommandsUpdate> {
    let commands: Vec<_> = skills
        .skills()
        .map(Skill::metadata)
        .filter(|skill| skill.user_invocable && lookup(&skill.name).is_none())
        .map(|skill| {
            let hint = skill.argument_hint.clone();
            AvailableCommand::new(&skill.name, &skill.description).input(hint.map(|hint| {
                AvailableCommandInput::Unstructured(UnstructuredCommandInput::new(hint))
            }))
        })
        .collect();
    (!commands.is_empty()).then(|| AvailableCommandsUpdate::new(commands))
}

#[cfg(test)]
mod content_tests;
#[cfg(test)]
mod tests;
