//! The question to the editor for a call that waits on the user, and what its answer decides.
//!
//! The editor reads every text block as Markdown, so the command comes first and verbatim in a
//! fence, then what Miso says itself, then what the model wrote, each in its own block and fenced
//! where it is not Miso's text.

use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionKind, RequestPermissionOutcome, RequestPermissionRequest,
    SessionId, ToolCallContent, ToolCallUpdate, ToolCallUpdateFields,
};
use serde_json::Value;

use super::text::{escaped, fenced};
use miso_core::mcp_permissions::McpRule;
use miso_core::protocol::Decision;
use miso_core::tool::{ApprovalRequest, ApprovalSubject};
use miso_core::types::{GateReview, ToolItem};

/// Present the original CLI choices, retaining their IDs and persistence.
pub(crate) fn external_request(
    session: &SessionId,
    owner: &miso_core::types::Session,
    request: &miso_core::types::ExternalPermission,
) -> RequestPermissionRequest {
    use miso_core::types::ExternalChoice;
    let options = request
        .options
        .iter()
        .map(|option| {
            let kind = match option.kind {
                ExternalChoice::AllowOnce => PermissionOptionKind::AllowOnce,
                ExternalChoice::AllowAlways => PermissionOptionKind::AllowAlways,
                ExternalChoice::RejectOnce => PermissionOptionKind::RejectOnce,
                ExternalChoice::RejectAlways => PermissionOptionKind::RejectAlways,
            };
            PermissionOption::new(option.id.clone(), escaped(&option.name), kind)
        })
        .collect::<Vec<_>>();
    let title = format!(
        "{} · {}",
        owner.settings().model.provider(),
        escaped(&request.title)
    );
    let fields = ToolCallUpdateFields::new().title(title);
    let activity = owner
        .turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .filter(|turn| turn.ended_at().is_none())
        .and_then(|turn| {
            turn.items().iter().find_map(|item| match &**item {
                miso_core::types::Item::External(activity)
                    if activity.call_id() == request.call_id =>
                {
                    Some(activity.id())
                }
                _ => None,
            })
        });
    let call = ToolCallUpdate::new(activity.unwrap_or(request.id).to_string(), fields);
    RequestPermissionRequest::new(session.clone(), call, options)
}

const ALLOW_ONCE: &str = "allow_once";
const ALLOW_ALWAYS: &str = "allow_always";
const REJECT_ONCE: &str = "reject_once";

/// The rules "Always allow" would remember: a shell call's offer, or an MCP call's exact rule.
fn offered_rules(approval: &ApprovalRequest) -> Vec<String> {
    match &approval.subject {
        ApprovalSubject::Shell(shell) => shell
            .offer
            .iter()
            .map(|rule| escaped(&rule.to_string()))
            .collect(),
        ApprovalSubject::Mcp(mcp) => McpRule::exact(&mcp.server, &mcp.tool)
            .iter()
            .map(|rule| escaped(&rule.to_string()))
            .collect(),
        ApprovalSubject::Other => Vec::new(),
    }
}

/// The question to the editor: the whole command, where and how it runs, what a call asking for
/// full access needs and why, the reason of an escalation, and the rules "Always allow" would
/// add, in that option's label. The call is named by its Miso item id, as its updates are, and
/// carries the title its card has, as a `session/resume` sends no call for the editor to have one
/// from. What is shown never decides anything.
pub(crate) fn approval_request(
    session: &SessionId,
    tool: &ToolItem,
    approval: &ApprovalRequest,
) -> RequestPermissionRequest {
    let mut blocks = Vec::new();
    let mut reasons = Vec::new();
    match &approval.subject {
        ApprovalSubject::Shell(shell) => {
            blocks.push(fenced(&escaped(&shell.command)));
            let mut facts = Vec::new();
            if let Some(justification) = shell.justification.as_deref() {
                blocks.push("Needs: full access to your machine".to_owned());
                reasons.push(("Reason:", justification.as_str()));
            }
            let detail = |key: &str| approval.details.get(key);
            if let Some(root) = detail("workspace_root").and_then(Value::as_str) {
                facts.push(format!("Workspace Root: {root}"));
            }
            if let Some(shell) = detail("shell").and_then(Value::as_str) {
                facts.push(format!("Shell: {shell} -c"));
            }
            if let Some(timeout) = detail("timeout_ms") {
                facts.push(format!("Timeout: {timeout} ms"));
            }
            if !facts.is_empty() {
                blocks.push(fenced(&escaped(&facts.join("\n"))));
            }
        }
        ApprovalSubject::Mcp(mcp) => {
            blocks.push(fenced(&escaped(&format!(
                "Server: {}\nTool: {}",
                mcp.server, mcp.tool
            ))));
            blocks.push(fenced(&escaped(&format!("{:#}", mcp.arguments))));
        }
        ApprovalSubject::Other => blocks.push(fenced(&escaped(&approval.details.to_string()))),
    }
    let escalation = match tool.review() {
        Some(GateReview::Escalated(reason)) => Some(reason.as_str()),
        _ => None,
    };
    if let Some(reason) = escalation {
        reasons.push(("Why you are asked:", reason));
    }
    for (label, text) in reasons {
        blocks.push(label.to_owned());
        blocks.push(fenced(&escaped(text)));
    }
    let rules = offered_rules(approval);
    let mut options = vec![PermissionOption::new(
        ALLOW_ONCE,
        "Allow once",
        PermissionOptionKind::AllowOnce,
    )];
    if !rules.is_empty() {
        options.push(PermissionOption::new(
            ALLOW_ALWAYS,
            format!("Always allow {}", rules.join(", ")),
            PermissionOptionKind::AllowAlways,
        ));
    }
    options.push(PermissionOption::new(
        REJECT_ONCE,
        "Deny",
        PermissionOptionKind::RejectOnce,
    ));
    let fields = ToolCallUpdateFields::new()
        .kind(super::kind(tool.kind()))
        .title(super::title(tool, tool.canonical_arguments()))
        .content(
            blocks
                .into_iter()
                .map(ToolCallContent::from)
                .collect::<Vec<_>>(),
        );
    let call = ToolCallUpdate::new(tool.id().to_string(), fields);
    RequestPermissionRequest::new(session.clone(), call, options)
}

/// What the editor's answer decides for the call it was asked about. Anything but one of the
/// options that were offered, whatever it is called, decides nothing.
pub(crate) fn approval_decision(
    outcome: &RequestPermissionOutcome,
    approval: &ApprovalRequest,
) -> Option<Decision> {
    let RequestPermissionOutcome::Selected(selected) = outcome else {
        return None;
    };
    match selected.option_id.0.as_ref() {
        ALLOW_ONCE => Some(Decision::Approve { note: None }),
        ALLOW_ALWAYS if !offered_rules(approval).is_empty() => {
            Some(Decision::Remember { note: None })
        }
        REJECT_ONCE => Some(Decision::Deny { note: None }),
        _ => None,
    }
}
