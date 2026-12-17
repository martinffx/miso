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
use crate::agent::protocol::Decision;
use crate::agent::types::{GateReview, ToolItem};
use crate::tool::ApprovalRequest;

const ALLOW_ONCE: &str = "allow_once";
const ALLOW_ALWAYS: &str = "allow_always";
const REJECT_ONCE: &str = "reject_once";

/// The rules "Always allow" would remember: none for an Unsandboxed Request, which only the user
/// approves, once, or for a call that offers none.
fn offered_rules(approval: &ApprovalRequest) -> Vec<String> {
    approval
        .shell
        .iter()
        .filter(|shell| !shell.user_only())
        .flat_map(|shell| shell.offer.iter().map(|rule| escaped(&rule.to_string())))
        .collect()
}

/// The question to the editor: the whole command, where and how it runs, the reason of an
/// Unsandboxed Request or of an escalation, and the rules "Always allow" would add, in that
/// option's label. The call is named by its Miso item id, as its updates are; the fields repeat
/// what the editor needs in case it has not seen the call. What is shown never decides anything.
pub(in crate::acp) fn approval_request(
    session: &SessionId,
    tool: &ToolItem,
    approval: &ApprovalRequest,
) -> RequestPermissionRequest {
    let mut blocks = Vec::new();
    let mut by_model = Vec::new();
    let title = match &approval.shell {
        Some(shell) => {
            blocks.push(fenced(&escaped(&shell.command)));
            let mut facts = Vec::new();
            let mut title = escaped(&shell.command);
            if let Some(justification) = shell.justification.as_deref() {
                title = format!("Run unsandboxed: {title}");
                blocks.push("Runs unsandboxed, outside the Sandbox.".to_owned());
                by_model.push((
                    "The model's reason for running it unsandboxed:",
                    justification.as_str(),
                ));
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
            title
        }
        None => {
            blocks.push(fenced(&escaped(&approval.details.to_string())));
            escaped(&approval.title)
        }
    };
    let escalation = match tool.review() {
        Some(GateReview::Escalated(reason)) => Some(reason.as_str()),
        _ => None,
    };
    if let Some(reason) = escalation {
        by_model.push(("The Decision Model's reason for asking you:", reason));
    }
    for (label, text) in by_model {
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
        "Reject",
        PermissionOptionKind::RejectOnce,
    ));
    let fields = ToolCallUpdateFields::new()
        .kind(super::kind(tool.kind()))
        .title(title)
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
pub(in crate::acp) fn approval_decision(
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
