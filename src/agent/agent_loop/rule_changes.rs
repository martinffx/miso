use super::send_error;
use crate::agent::live_session::LiveSession;
use crate::agent::mcp_permissions::McpRule;
use crate::agent::protocol::AgentError;
use crate::agent::shell_permissions::{LoopRules, PermissionRule};
use crate::agent::types::Session;
use crate::agent::types::event::Rejection;

/// Makes the live rule handle reflect `session`'s stored shell rules. Only the root loop holds a
/// writer, so a child loop (or a loop with no rules) leaves the handle alone.
pub(super) fn activate_session_rules(rules: &LoopRules, session: &Session) {
    if let Some(writer) = rules.writer() {
        writer.sync(session);
    }
}

pub(super) enum SessionRuleChange {
    Add(Vec<PermissionRule>),
    AddMcp(Vec<McpRule>),
    Remove(PermissionRule),
    RemoveMcp(McpRule),
    Yolo(bool),
}

/// Applies a shell or MCP rule change to the root Session: draft, decide, then commit and publish,
/// the same order as a tool approval. A refused change reports an error and leaves both the
/// Session and the live rules as they were.
pub(super) fn apply_session_rule_change(
    rules: &LoopRules,
    live: &mut LiveSession,
    change: SessionRuleChange,
) {
    let Some(writer) = rules.writer() else {
        send_error(
            live,
            AgentError::Other("permission rules are not available here".to_string()),
        );
        return live.record_rejection(Rejection::RulesRefused);
    };
    let mut prepared = live.draft();
    let changed = match change {
        SessionRuleChange::Add(added) => prepared
            .apply_decider(|s| s.add_shell_rules(&added))
            .map(|()| true),
        SessionRuleChange::AddMcp(added) => prepared
            .apply_decider(|s| s.add_mcp_rules(&added))
            .map(|()| true),
        SessionRuleChange::Remove(rule) => prepared.apply_decider(|s| s.remove_shell_rule(&rule)),
        SessionRuleChange::RemoveMcp(rule) => prepared.apply_decider(|s| s.remove_mcp_rule(&rule)),
        SessionRuleChange::Yolo(on) => prepared.apply_decider(|s| s.set_yolo(on)).map(|()| true),
    };
    match changed {
        Err(error) => {
            send_error(live, AgentError::Other(error.request_message()));
            return live.record_rejection(Rejection::RulesRefused);
        }
        Ok(false) => return,
        Ok(true) => {}
    }
    if prepared.events().is_empty() {
        return;
    }
    live.commit_or_report(prepared);
    writer.sync(live.session());
}
