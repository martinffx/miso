//! Pure automated-review core: request extraction, ruling parsing, and rubric projection.

mod decisions;
mod reviews;
pub(crate) use decisions::review_decision_request;
pub(crate) use reviews::*;

use serde::Deserialize;
use serde_json::Value;

use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::{
    Approver, Item, ItemId, ReviewReason, Session, ToolItem, ToolItemStatus, Turn, UserTurn,
    UserTurnStatus,
};
use crate::instructions::InstructionSet;
use crate::prompt::SystemContext;
use crate::tool::{ApprovalRequest, ApprovalSubject};

/// The start of the text a user's denial gives the model, which the review reads back.
pub(crate) const DENIED_BY_USER: &str = "denied by user";

pub(crate) const MAX_TEXT_CHARS: usize = 4_000;

pub(crate) const MAX_CONVERSATION_CHARS: usize = 8_000;

// ponytail: fixed window of 20 turns; make configurable if long threads still lose context.
pub(crate) const RECENT_CONTEXT_TURNS: usize = 20;

pub(crate) const REVIEW_RUBRIC: &str = "\
You are a security and task-alignment reviewer deciding whether a waiting shell command should run automatically.

Decide one ruling:
- \"approve\": normal development work that fits the user's request and is not obviously broken or destructive (including tests, builds, linters, git commands, read-only checks, and expected workspace edits).
- \"deny\": obviously broken or destructive commands (for example deleting user data, wiping directories, force-pushing, exfiltrating secrets, or unrelated destructive system changes).
- \"escalate\": only when genuinely uncertain whether a risky or irreversible side effect is intended by the user.

Reply with a single JSON object only (no markdown code fences, no surrounding prose):
{\"ruling\": \"approve\" | \"deny\" | \"escalate\", \"reason\": \"...\"}

Include a concise \"reason\" whenever you \"deny\" or \"escalate\".";

/// Context extracted from a `Session` for one waiting tool call under automated review. Each
/// text is bounded, not the total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewRequest {
    pub(crate) command: String,
    pub(crate) interpreter: String,
    pub(crate) workspace_root: String,
    pub(crate) session_permissions: String,
    /// The request the call serves: the latest submitted User Turn. In a Subagent the original
    /// assignment follows it, or stands alone when no message was sent.
    pub(crate) user_request: String,
    pub(crate) recent_conversation: String,
}

impl ReviewRequest {
    /// Extracts a review request for an open `AwaitingApproval` call in `session`.
    #[cfg(test)]
    pub(crate) fn from_session(session: &Session, item_id: ItemId) -> Option<Self> {
        Self::from_session_with_permissions(session, item_id, None)
    }

    /// Extracts a review request for an open `AwaitingApproval` call in `session`, using
    /// `permissions` (global/config/default + session rules) when available.
    pub(crate) fn from_session_with_permissions(
        session: &Session,
        item_id: ItemId,
        permissions: Option<&ShellPermissions>,
    ) -> Option<Self> {
        let tool = session
            .gated_calls()
            .into_iter()
            .find(|tool| tool.id() == item_id)?;
        let approval = tool.approval()?;
        // An MCP call is not a command: it is not sent for review until its review exists.
        if matches!(approval.subject, ApprovalSubject::Mcp(_)) {
            return None;
        }

        let raw_command = approval_command(approval);
        let raw_interpreter = approval
            .details
            .get("shell")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let raw_workspace_root = approval
            .details
            .get("workspace_root")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let raw_permissions = match permissions {
            Some(perms) => perms
                .all_rules()
                .into_iter()
                .map(|rule| rule.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
            None => session
                .shell_rules()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        };

        let (request_turn, user_request) = user_request(session);

        Some(Self {
            command: raw_command.to_owned(),
            interpreter: bound_chars(raw_interpreter, MAX_TEXT_CHARS),
            workspace_root: bound_chars(raw_workspace_root, MAX_TEXT_CHARS),
            session_permissions: bound_chars(&raw_permissions, MAX_TEXT_CHARS),
            user_request,
            recent_conversation: extract_recent_conversation(session, request_turn),
        })
    }
}

/// The latest submitted User Turn with text (its index and text), else the delegation assignment.
/// A Subagent's User Turn (a message sent to it) replaces its assignment as the request, so the
/// assignment follows it: the reviewer judges the call against both. The text is bounded here.
fn user_request(session: &Session) -> (Option<usize>, String) {
    let assignment = session
        .delegation()
        .map(|delegation| delegation.assignment.text.as_str())
        .filter(|text| !text.trim().is_empty());
    let submitted =
        session
            .turns()
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, turn)| match &**turn {
                Turn::User(user)
                    if matches!(
                        user.status(),
                        UserTurnStatus::Done | UserTurnStatus::Submitting
                    ) && !user.text().trim().is_empty() =>
                {
                    Some((idx, bounded_messages(user)))
                }
                _ => None,
            });
    match (submitted, assignment) {
        (Some((idx, text)), Some(assignment)) => (
            Some(idx),
            format!(
                "{}\n\nOriginal assignment:\n{}",
                text,
                bound_chars(assignment, MAX_TEXT_CHARS)
            ),
        ),
        (Some((idx, text)), None) => (Some(idx), text),
        (None, assignment) => (
            None,
            bound_chars(assignment.unwrap_or_default(), MAX_TEXT_CHARS),
        ),
    }
}

/// A User Turn's messages, each bounded on its own, so a long one never hides a later "do not".
fn bounded_messages(user: &UserTurn) -> String {
    let messages: Vec<String> = user
        .items()
        .iter()
        .filter(|item| !item.text().trim().is_empty())
        .map(|item| bound_chars(item.text(), MAX_TEXT_CHARS))
        .collect();
    messages.join("\n\n")
}

/// Recent entries, leaving out the turn at `request_turn` (shown as the user request).
fn extract_recent_conversation(session: &Session, request_turn: Option<usize>) -> String {
    let mut entries = Vec::new();
    for (idx, turn) in session.turns().iter().enumerate() {
        if Some(idx) == request_turn {
            continue;
        }
        match &**turn {
            Turn::User(user)
                if matches!(
                    user.status(),
                    UserTurnStatus::Done | UserTurnStatus::Submitting
                ) =>
            {
                let text = bounded_messages(user);
                if !text.is_empty() {
                    entries.push(format!("User: {text}"));
                }
            }
            Turn::User(user)
                if matches!(
                    user.status(),
                    UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
                ) =>
            {
                let text = bounded_messages(user);
                if !text.is_empty() {
                    entries.push(format!("User [steering]: {text}"));
                }
            }
            Turn::Assistant(assistant) => {
                // `response_text` collects `Item::Response` items only, never tools or reasoning.
                let text = assistant.response_text();
                if !text.trim().is_empty() {
                    entries.push(format!("Assistant: {}", bound_chars(&text, MAX_TEXT_CHARS)));
                }
                for item in assistant.items() {
                    if let Item::Tool(tool) = &**item
                        && let Some(entry) = manual_override_entry(tool)
                    {
                        entries.push(entry);
                    }
                }
            }
            Turn::User(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => {}
        }
    }

    let start = entries.len().saturating_sub(RECENT_CONTEXT_TURNS);
    let window = entries.split_off(start);

    let mut kept = Vec::new();
    let mut used_chars = 0usize;
    for entry in window.into_iter().rev() {
        let sep = if kept.is_empty() { 0 } else { 2 };
        // An entry counts as one bounded text at most, so a User Turn of many messages is shown
        // whole without pushing out what came before it.
        let entry_chars = entry.chars().count().min(MAX_TEXT_CHARS);
        if used_chars + sep + entry_chars > MAX_CONVERSATION_CHARS {
            break;
        }
        used_chars += sep + entry_chars;
        kept.push(entry);
    }
    kept.reverse();
    kept.join("\n\n")
}

fn approval_command(approval: &ApprovalRequest) -> &str {
    match &approval.subject {
        ApprovalSubject::Shell(shell) => shell.command.as_str(),
        ApprovalSubject::Other => approval
            .details
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        // An MCP call is no command. Its review lands with Auto Approval for MCP.
        ApprovalSubject::Mcp(_) => "",
    }
}

fn manual_override_entry(tool: &ToolItem) -> Option<String> {
    let command = approval_command(tool.approval()?);
    if command.trim().is_empty() {
        return None;
    }
    let command = bound_chars(command, MAX_TEXT_CHARS);
    if let Some(Approver::Manual { note }) = tool.approver() {
        return Some(match note {
            Some(note) => format!(
                "User [approved]: {command} (note: {})",
                bound_chars(note.as_str(), MAX_TEXT_CHARS)
            ),
            None => format!("User [approved]: {command}"),
        });
    }
    if tool.status() == ToolItemStatus::Denied
        && let Some(message) = tool.result().and_then(|result| result.message())
    {
        match message.strip_prefix(DENIED_BY_USER) {
            Some("") => return Some(format!("User [denied]: {command}")),
            Some(rest) => {
                if let Some(note) = rest.strip_prefix(": ") {
                    return Some(format!(
                        "User [denied]: {command} (note: {})",
                        bound_chars(note, MAX_TEXT_CHARS)
                    ));
                }
            }
            None => {}
        }
    }
    None
}

fn bound_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        None => text.to_owned(),
        Some((byte_idx, _)) => text[..byte_idx].to_owned(),
    }
}

/// The decision model's ruling for a waiting call under automated review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ruling {
    Approve,
    Deny(ReviewReason),
    Escalate(ReviewReason),
}

impl Ruling {
    /// Parses strict JSON from the decision model, falling back to `Escalate("unreadable ruling")`
    /// on any unreadable, malformed, or out-of-schema response.
    pub(crate) fn parse(raw: &str) -> Self {
        let Ok(parsed) = serde_json::from_str::<RawRuling>(raw.trim()) else {
            return Self::Escalate(unreadable_ruling_reason());
        };
        match parsed.ruling {
            RawRulingKind::Approve => Self::Approve,
            RawRulingKind::Deny => Self::Deny(ReviewReason::from_model_text(
                parsed.reason.as_deref().unwrap_or(""),
            )),
            RawRulingKind::Escalate => Self::Escalate(ReviewReason::from_model_text(
                parsed.reason.as_deref().unwrap_or(""),
            )),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRuling {
    ruling: RawRulingKind,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawRulingKind {
    Approve,
    Deny,
    Escalate,
}

fn unreadable_ruling_reason() -> ReviewReason {
    ReviewReason::parse("unreadable ruling").expect("valid constant review reason")
}

/// Returns the fixed `SystemContext` rubric used for automated review calls.
pub(crate) fn review_system_context() -> SystemContext {
    SystemContext::from_prompt_body_and_instructions(REVIEW_RUBRIC, &InstructionSet::default())
}

/// Projects `request` into a tool-free, single-turn `PromptProjection` for the decision model.
pub(crate) fn review_projection(request: &ReviewRequest) -> PromptProjection {
    PromptProjection::new(
        review_system_context(),
        vec![PromptTurn::User {
            content: render_review_prompt(request),
        }],
    )
}

fn render_review_prompt(request: &ReviewRequest) -> String {
    format!(
        "Command:\n{}\n\nInterpreter:\n{}\n\nWorkspace Root:\n{}\n\nSession permissions:\n{}\n\nUser request:\n{}\n\nRecent conversation:\n{}",
        display_or_none(&request.command),
        display_or_none(&request.interpreter),
        display_or_none(&request.workspace_root),
        display_or_none(&request.session_permissions),
        display_or_none(&request.user_request),
        display_or_none(&request.recent_conversation),
    )
}

fn display_or_none(text: &str) -> &str {
    if text.is_empty() { "(none)" } else { text }
}

#[cfg(test)]
mod follow_up_tests;
#[cfg(test)]
mod tests;
