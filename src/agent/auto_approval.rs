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
    Approver, Item, ItemId, ReviewReason, Session, ToolItem, ToolItemStatus, Turn, UserTurnStatus,
};
use crate::instructions::InstructionSet;
use crate::prompt::SystemContext;
use crate::tool::ApprovalRequest;

pub(crate) const MAX_COMMAND_CHARS: usize = 4_000;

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

/// Bounded context extracted from a `Session` for one waiting tool call under automated review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewRequest {
    pub(crate) command: String,
    pub(crate) interpreter: String,
    pub(crate) workspace_root: String,
    pub(crate) session_permissions: String,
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

        Some(Self {
            command: bound_chars(raw_command, MAX_COMMAND_CHARS),
            interpreter: bound_chars(raw_interpreter, MAX_TEXT_CHARS),
            workspace_root: bound_chars(raw_workspace_root, MAX_TEXT_CHARS),
            session_permissions: bound_chars(&raw_permissions, MAX_TEXT_CHARS),
            recent_conversation: extract_recent_conversation(session),
        })
    }
}

fn extract_recent_conversation(session: &Session) -> String {
    let turns = session.turns();
    let has_submitted_user = turns.iter().any(|turn| {
        matches!(
            &**turn,
            Turn::User(user)
                if matches!(user.status(), UserTurnStatus::Done | UserTurnStatus::Submitting)
        )
    });

    let delegation_entry = (!has_submitted_user)
        .then(|| session.delegation())
        .flatten()
        .map(|delegation| delegation.assignment.text.as_str())
        .filter(|text| !text.trim().is_empty())
        .map(|text| format!("User: {}", bound_chars(text, MAX_TEXT_CHARS)));

    let mut entries = Vec::new();
    for turn in turns {
        match &**turn {
            Turn::User(user)
                if matches!(
                    user.status(),
                    UserTurnStatus::Done | UserTurnStatus::Submitting
                ) =>
            {
                let text = user.text();
                if !text.trim().is_empty() {
                    entries.push(format!("User: {}", bound_chars(&text, MAX_TEXT_CHARS)));
                }
            }
            Turn::User(user)
                if matches!(
                    user.status(),
                    UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
                ) =>
            {
                let text = user.text();
                if !text.trim().is_empty() {
                    entries.push(format!(
                        "User [steering]: {}",
                        bound_chars(&text, MAX_TEXT_CHARS)
                    ));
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
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {}
        }
    }

    let tail_limit = if delegation_entry.is_some() {
        RECENT_CONTEXT_TURNS.saturating_sub(1)
    } else {
        RECENT_CONTEXT_TURNS
    };
    let start = entries.len().saturating_sub(tail_limit);
    let mut window =
        Vec::with_capacity(entries.len() - start + usize::from(delegation_entry.is_some()));
    if let Some(entry) = delegation_entry {
        window.push(entry);
    }
    window.extend(entries.into_iter().skip(start));

    let mut kept = Vec::new();
    let mut used_chars = 0usize;
    for entry in window.into_iter().rev() {
        let sep = if kept.is_empty() { 0 } else { 2 };
        let entry_chars = entry.chars().count();
        if used_chars + sep + entry_chars > MAX_CONVERSATION_CHARS {
            if kept.is_empty() {
                kept.push(bound_chars(&entry, MAX_CONVERSATION_CHARS));
            }
            break;
        }
        used_chars += sep + entry_chars;
        kept.push(entry);
    }
    kept.reverse();
    kept.join("\n\n")
}

fn approval_command(approval: &ApprovalRequest) -> &str {
    approval
        .shell
        .as_ref()
        .map(|shell| shell.command.as_str())
        .or_else(|| approval.details.get("command").and_then(Value::as_str))
        .unwrap_or_default()
}

fn manual_override_entry(tool: &ToolItem) -> Option<String> {
    let command = approval_command(tool.approval()?);
    if command.trim().is_empty() {
        return None;
    }
    let command = bound_chars(command, MAX_COMMAND_CHARS);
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
        if let Some(note) = message.strip_prefix("denied by user: ") {
            return Some(format!(
                "User [denied]: {command} (note: {})",
                bound_chars(note, MAX_TEXT_CHARS)
            ));
        }
        if message == "denied by user" {
            return Some(format!("User [denied]: {command}"));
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
        "Command:\n{}\n\nInterpreter:\n{}\n\nWorkspace Root:\n{}\n\nSession permissions:\n{}\n\nRecent conversation:\n{}",
        display_or_none(&request.command),
        display_or_none(&request.interpreter),
        display_or_none(&request.workspace_root),
        display_or_none(&request.session_permissions),
        display_or_none(&request.recent_conversation),
    )
}

fn display_or_none(text: &str) -> &str {
    if text.is_empty() { "(none)" } else { text }
}

#[cfg(test)]
mod tests;
