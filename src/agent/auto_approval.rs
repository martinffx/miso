//! Pure automated-review core: request extraction, ruling parsing, and rubric projection.

mod reviews;
#[expect(unused_imports, reason = "wired into the agent loop in T6")]
pub(crate) use reviews::*;

use serde::Deserialize;
use serde_json::Value;

use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::types::{ItemId, ReviewReason, Session, Turn, UserTurnStatus};
use crate::instructions::InstructionSet;
use crate::prompt::SystemContext;

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
pub(crate) const MAX_COMMAND_CHARS: usize = 4_000;

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
pub(crate) const MAX_TEXT_CHARS: usize = 4_000;

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
pub(crate) const REVIEW_RUBRIC: &str = "\
You are a security and task-alignment reviewer deciding whether a waiting shell command should run automatically.

Decide one ruling:
- \"approve\": routine work that clearly fits the user's request and stays safe within the Workspace Root.
- \"deny\": destructive, irreversible, or off-task actions (for example deleting user data, force-pushing, exfiltrating secrets, or unrelated system changes).
- \"escalate\": anything ambiguous, risky, or needing human confirmation when you are unsure.

Reply with a single JSON object only (no markdown code fences, no surrounding prose):
{\"ruling\": \"approve\" | \"deny\" | \"escalate\", \"reason\": \"...\"}

Include a concise \"reason\" whenever you \"deny\" or \"escalate\".";

/// Bounded context extracted from a `Session` for one waiting tool call under automated review.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewRequest {
    pub(crate) command: String,
    pub(crate) interpreter: String,
    pub(crate) workspace_root: String,
    pub(crate) user_request: String,
    pub(crate) recent_assistant_text: String,
}

impl ReviewRequest {
    /// Extracts a review request for an open `AwaitingApproval` call in `session`.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired into the agent loop in T5/T6")
    )]
    pub(crate) fn from_session(session: &Session, item_id: ItemId) -> Option<Self> {
        let tool = session
            .gated_calls()
            .into_iter()
            .find(|tool| tool.id() == item_id)?;
        let approval = tool.approval()?;

        let raw_command = approval
            .shell
            .as_ref()
            .map(|shell| shell.command.as_str())
            .or_else(|| approval.details.get("command").and_then(Value::as_str))
            .unwrap_or_default();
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

        let (raw_user_request, raw_recent_assistant_text) = extract_turn_context(session);

        Some(Self {
            command: bound_chars(raw_command, MAX_COMMAND_CHARS),
            interpreter: bound_chars(raw_interpreter, MAX_TEXT_CHARS),
            workspace_root: bound_chars(raw_workspace_root, MAX_TEXT_CHARS),
            user_request: bound_chars(&raw_user_request, MAX_TEXT_CHARS),
            recent_assistant_text: bound_chars(&raw_recent_assistant_text, MAX_TEXT_CHARS),
        })
    }
}

fn extract_turn_context(session: &Session) -> (String, String) {
    let turns = session.turns();
    let latest_submitted_idx = turns.iter().rposition(|turn| {
        matches!(
            &**turn,
            Turn::User(user)
                if matches!(user.status(), UserTurnStatus::Done | UserTurnStatus::Submitting)
        )
    });

    let mut request_parts = Vec::new();
    if let Some(user) = latest_submitted_idx.and_then(|idx| turns[idx].as_user()) {
        let text = user.text();
        if !text.trim().is_empty() {
            request_parts.push(text);
        }
    } else if let Some(delegation) = session.delegation() {
        let text = &delegation.assignment.text;
        if !text.trim().is_empty() {
            request_parts.push(text.clone());
        }
    }

    let tail_start = latest_submitted_idx.map_or(0, |idx| idx + 1);
    let mut assistant_parts = Vec::new();
    for turn in turns.iter().skip(tail_start) {
        match &**turn {
            Turn::User(user)
                if matches!(
                    user.status(),
                    UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
                ) =>
            {
                let text = user.text();
                if !text.trim().is_empty() {
                    request_parts.push(format!("[steering] {text}"));
                }
            }
            Turn::Assistant(assistant) => {
                // `response_text` collects `Item::Response` items only, never tools or reasoning.
                let text = assistant.response_text();
                if !text.trim().is_empty() {
                    assistant_parts.push(text);
                }
            }
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {}
        }
    }

    (request_parts.join("\n\n"), assistant_parts.join("\n\n"))
}

fn bound_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        None => text.to_owned(),
        Some((byte_idx, _)) => text[..byte_idx].to_owned(),
    }
}

/// The decision model's ruling for a waiting call under automated review.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ruling {
    Approve,
    Deny(ReviewReason),
    Escalate(ReviewReason),
}

impl Ruling {
    /// Parses strict JSON from the decision model, falling back to `Escalate("unreadable ruling")`
    /// on any unreadable, malformed, or out-of-schema response.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "wired into the agent loop in T5/T6")
    )]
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
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
pub(crate) fn review_system_context() -> SystemContext {
    SystemContext::from_prompt_body_and_instructions(REVIEW_RUBRIC, &InstructionSet::default())
}

/// Projects `request` into a tool-free, single-turn `PromptProjection` for the decision model.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "wired into the agent loop in T5/T6")
)]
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
        "Command:\n{}\n\nInterpreter:\n{}\n\nWorkspace Root:\n{}\n\nUser request:\n{}\n\nRecent assistant text:\n{}",
        display_or_none(&request.command),
        display_or_none(&request.interpreter),
        display_or_none(&request.workspace_root),
        display_or_none(&request.user_request),
        display_or_none(&request.recent_assistant_text),
    )
}

fn display_or_none(text: &str) -> &str {
    if text.is_empty() { "(none)" } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssignmentProvenance, AssistantTurn, CallSettings, DelegatedAssignment, DelegationMetadata,
        Item, ReasoningItem, ReasoningItemStatus, ResponseItem, ToolItem, ToolItemOrigin,
        ToolItemStatus, Turn, TurnStatus, UserTurn, fixture_tool_result,
    };
    use crate::tool::{ApprovalRequest, ShellApproval};
    use chrono::Utc;
    use serde_json::json;
    use uuid::Uuid;

    fn shell_approval(command: &str, shell: &str, workspace_root: &str) -> ApprovalRequest {
        ApprovalRequest {
            title: "Run shell command".into(),
            details: json!({
                "command": command,
                "shell": shell,
                "workspace_root": workspace_root,
                "timeout_ms": 30_000,
            }),
            shell: Some(ShellApproval {
                command: command.into(),
                offer: Vec::new(),
            }),
        }
    }

    fn awaiting_shell_tool(command: &str, shell: &str, workspace_root: &str) -> ToolItem {
        ToolItem::fixture_gated(
            "shell",
            json!({ "command": command }).to_string(),
            ToolItemStatus::AwaitingApproval,
            json!({ "command": command }),
            shell_approval(command, shell, workspace_root),
        )
    }

    #[test]
    fn from_session_extracts_fields_steering_and_recent_assistant_text_without_tool_outputs() {
        let now = Utc::now();
        let old_read = ToolItem::fixture(
            "read",
            r#"{"path":"secret.txt"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "PRIOR_TOOL_OUTPUT_MUST_NOT_APPEAR".into(),
            )),
        );
        let user_read = ToolItem::fixture(
            "read",
            r#"{"path":"ctx.txt"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "USER_FILE_TOOL_OUTPUT_MUST_NOT_APPEAR".into(),
            )),
        )
        .with_origin(ToolItemOrigin::user_context("call_user_ctx"));
        let current_read = ToolItem::fixture(
            "read",
            r#"{"path":"notes.txt"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "CURRENT_TOOL_OUTPUT_MUST_NOT_APPEAR".into(),
            )),
        );
        let gated = awaiting_shell_tool("cargo test --locked", "/bin/zsh", "/repo/work");
        let gated_id = gated.id();

        let session = Session::with_turns_for_test(vec![
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["Older user request should not win"],
                UserTurnStatus::Done,
            )),
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Finalized,
                now,
                vec![
                    Item::Response(ResponseItem::for_test(
                        "OLDER_ASSISTANT_TEXT_MUST_NOT_APPEAR",
                    )),
                    Item::Tool(old_read),
                ],
            )),
            Turn::User(
                UserTurn::for_test(
                    Uuid::new_v4(),
                    now,
                    &["Run the unit test suite"],
                    UserTurnStatus::Done,
                )
                .with_tool_item(user_read),
            ),
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![
                    Item::Reasoning(ReasoningItem::new(
                        "HIDDEN_REASONING_MUST_NOT_APPEAR",
                        ReasoningItemStatus::Completed,
                    )),
                    Item::Response(ResponseItem::for_test("Checking workspace first.")),
                    Item::Tool(current_read),
                    Item::Response(ResponseItem::for_test(" Now running tests.")),
                    Item::Tool(gated),
                ],
            )),
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["Focus on agent tests"],
                UserTurnStatus::Ready,
            )),
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["Preparing context"],
                UserTurnStatus::Materializing,
            )),
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["Also check lint"],
                UserTurnStatus::Pending,
            )),
        ]);

        let request = ReviewRequest::from_session(&session, gated_id)
            .expect("waiting shell call should produce a ReviewRequest");

        assert_eq!(request.command, "cargo test --locked");
        assert_eq!(request.interpreter, "/bin/zsh");
        assert_eq!(request.workspace_root, "/repo/work");
        assert!(request.user_request.contains("Run the unit test suite"));
        assert!(
            request
                .user_request
                .contains("[steering] Focus on agent tests")
        );
        assert!(
            request
                .user_request
                .contains("[steering] Preparing context")
        );
        assert!(request.user_request.contains("[steering] Also check lint"));
        assert!(!request.user_request.contains("Older user request"));
        assert!(
            !request
                .user_request
                .contains("USER_FILE_TOOL_OUTPUT_MUST_NOT_APPEAR")
        );

        assert_eq!(
            request.recent_assistant_text,
            "Checking workspace first. Now running tests."
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("OLDER_ASSISTANT_TEXT_MUST_NOT_APPEAR")
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("PRIOR_TOOL_OUTPUT_MUST_NOT_APPEAR")
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("CURRENT_TOOL_OUTPUT_MUST_NOT_APPEAR")
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("HIDDEN_REASONING_MUST_NOT_APPEAR")
        );
    }

    #[test]
    fn from_session_prefers_canonical_shell_command_and_falls_back_to_details() {
        let now = Utc::now();
        let details_only = ToolItem::fixture_gated(
            "shell",
            r#"{"command":"ls -la"}"#,
            ToolItemStatus::AwaitingApproval,
            json!({ "command": "ls -la" }),
            ApprovalRequest {
                title: "Run shell command".into(),
                details: json!({
                    "command": "ls -la",
                    "shell": "/bin/sh",
                    "workspace_root": "/tmp/ws",
                }),
                shell: None,
            },
        );
        let canonical = ToolItem::fixture_gated(
            "shell",
            r#"{"command":"pwd"}"#,
            ToolItemStatus::AwaitingApproval,
            json!({ "command": "pwd" }),
            ApprovalRequest {
                title: "Run shell command".into(),
                details: json!({
                    "command": "fallback_cmd",
                    "shell": "/bin/zsh",
                    "workspace_root": "/repo",
                }),
                shell: Some(ShellApproval {
                    command: "canonical_cmd".into(),
                    offer: Vec::new(),
                }),
            },
        );
        let details_only_id = details_only.id();
        let canonical_id = canonical.id();

        let session = Session::with_turns_for_test(vec![
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["List files"],
                UserTurnStatus::Submitting,
            )),
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![Item::Tool(details_only), Item::Tool(canonical)],
            )),
        ]);

        let fallback_req = ReviewRequest::from_session(&session, details_only_id).unwrap();
        assert_eq!(fallback_req.command, "ls -la");
        assert_eq!(fallback_req.interpreter, "/bin/sh");
        assert_eq!(fallback_req.workspace_root, "/tmp/ws");
        assert_eq!(fallback_req.user_request, "List files");
        assert_eq!(fallback_req.recent_assistant_text, "");

        let canonical_req = ReviewRequest::from_session(&session, canonical_id).unwrap();
        assert_eq!(canonical_req.command, "canonical_cmd");
    }

    #[test]
    fn from_session_uses_delegation_assignment_for_subagent_run() {
        let now = Utc::now();
        let prior_read = ToolItem::fixture(
            "read",
            r#"{"path":"Cargo.toml"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "PRIOR_TOOL_OUTPUT_MUST_NOT_APPEAR".into(),
            )),
        );
        let current_read = ToolItem::fixture(
            "read",
            r#"{"path":"notes.txt"}"#,
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "TOOL_OUTPUT_MUST_NOT_APPEAR".into(),
            )),
        );
        let gated = awaiting_shell_tool("cargo test --locked", "/bin/zsh", "/repo/work");
        let gated_id = gated.id();

        let mut session = Session::delegated(
            CallSettings::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect src/agent and run cargo test".into(),
                },
                "Run tests".into(),
            ),
        );
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Finalized,
                now,
                vec![
                    Item::Response(ResponseItem::for_test("Checked Cargo.toml.")),
                    Item::Tool(prior_read),
                ],
            )));
        session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![
                    Item::Reasoning(ReasoningItem::new(
                        "HIDDEN_REASONING_MUST_NOT_APPEAR",
                        ReasoningItemStatus::Completed,
                    )),
                    Item::Response(ResponseItem::for_test("Running the test suite now.")),
                    Item::Tool(current_read),
                    Item::Tool(gated),
                ],
            )));

        let request = ReviewRequest::from_session(&session, gated_id)
            .expect("waiting shell call in delegated run should produce a ReviewRequest");

        assert_eq!(request.command, "cargo test --locked");
        assert_eq!(request.interpreter, "/bin/zsh");
        assert_eq!(request.workspace_root, "/repo/work");
        assert_eq!(request.user_request, "Inspect src/agent and run cargo test");
        assert_eq!(
            request.recent_assistant_text,
            "Checked Cargo.toml.\n\nRunning the test suite now."
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("PRIOR_TOOL_OUTPUT_MUST_NOT_APPEAR")
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("TOOL_OUTPUT_MUST_NOT_APPEAR")
        );
        assert!(
            !request
                .recent_assistant_text
                .contains("HIDDEN_REASONING_MUST_NOT_APPEAR")
        );
    }

    #[test]
    fn from_session_ignores_whitespace_delegation_assignment_and_bounds_long_assignment() {
        let now = Utc::now();

        let gated_ws = awaiting_shell_tool("pwd", "/bin/zsh", "/repo");
        let gated_ws_id = gated_ws.id();
        let mut ws_session = Session::delegated(
            CallSettings::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn-ws".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "   \n\t  ".into(),
                },
                "Whitespace".into(),
            ),
        );
        ws_session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![Item::Tool(gated_ws)],
            )));
        let ws_req = ReviewRequest::from_session(&ws_session, gated_ws_id).unwrap();
        assert_eq!(ws_req.user_request, "");

        let gated_long = awaiting_shell_tool("pwd", "/bin/zsh", "/repo");
        let gated_long_id = gated_long.id();
        let long_assignment = "é".repeat(MAX_TEXT_CHARS + 50);
        let mut long_session = Session::delegated(
            CallSettings::default(),
            DelegationMetadata::new(
                Uuid::new_v4(),
                "spawn-long".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: long_assignment,
                },
                "Long".into(),
            ),
        );
        long_session
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![Item::Tool(gated_long)],
            )));
        let long_req = ReviewRequest::from_session(&long_session, gated_long_id).unwrap();
        assert_eq!(long_req.user_request.chars().count(), MAX_TEXT_CHARS);
        assert!(long_req.user_request.starts_with('é'));
    }

    #[test]
    fn from_session_bounds_long_utf8_fields_on_char_boundaries() {
        let now = Utc::now();
        let long_cmd = "😀".repeat(MAX_COMMAND_CHARS + 50);
        let long_user = "é".repeat(MAX_TEXT_CHARS + 50);
        let long_assistant = "中".repeat(MAX_TEXT_CHARS + 50);

        let gated = awaiting_shell_tool(&long_cmd, "/bin/zsh", "/repo");
        let gated_id = gated.id();

        let session = Session::with_turns_for_test(vec![
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &[&long_user],
                UserTurnStatus::Done,
            )),
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![
                    Item::Response(ResponseItem::for_test(&long_assistant)),
                    Item::Tool(gated),
                ],
            )),
        ]);

        let request = ReviewRequest::from_session(&session, gated_id).unwrap();
        assert_eq!(request.command.chars().count(), MAX_COMMAND_CHARS);
        assert_eq!(request.user_request.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(
            request.recent_assistant_text.chars().count(),
            MAX_TEXT_CHARS
        );
        assert!(request.command.starts_with('😀'));
        assert!(request.user_request.starts_with('é'));
        assert!(request.recent_assistant_text.starts_with('中'));
    }

    #[test]
    fn from_session_returns_none_for_non_waiting_incomplete_or_unknown_items() {
        let now = Utc::now();
        let approval = shell_approval("pwd", "/bin/zsh", "/repo");

        let pending = ToolItem::fixture("shell", "{}", ToolItemStatus::Pending, None);
        let approved = ToolItem::fixture_gated(
            "shell",
            "{}",
            ToolItemStatus::Approved,
            json!({ "command": "pwd" }),
            approval.clone(),
        );
        let running = ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None)
            .with_gate(json!({ "command": "pwd" }), approval.clone());
        let settled = ToolItem::fixture(
            "shell",
            "{}",
            ToolItemStatus::Completed,
            Some(fixture_tool_result(ToolItemStatus::Completed, "ok".into())),
        )
        .with_gate(json!({ "command": "pwd" }), approval);

        let ids = [pending.id(), approved.id(), running.id(), settled.id()];
        let session = Session::with_turns_for_test(vec![
            Turn::User(UserTurn::for_test(
                Uuid::new_v4(),
                now,
                &["Check status"],
                UserTurnStatus::Done,
            )),
            Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::AwaitingToolResponse,
                now,
                vec![
                    Item::Tool(pending),
                    Item::Tool(approved),
                    Item::Tool(running),
                    Item::Tool(settled),
                ],
            )),
        ]);

        for id in ids {
            assert_eq!(ReviewRequest::from_session(&session, id), None);
        }
        assert_eq!(ReviewRequest::from_session(&session, Uuid::new_v4()), None);

        // AwaitingApproval in a still-Streaming assistant turn is not yet gated.
        let streaming_gated = awaiting_shell_tool("pwd", "/bin/zsh", "/repo");
        let streaming_gated_id = streaming_gated.id();
        let streaming_session =
            Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                now,
                vec![Item::Tool(streaming_gated)],
            ))]);
        assert_eq!(
            ReviewRequest::from_session(&streaming_session, streaming_gated_id),
            None
        );
    }

    #[test]
    fn ruling_parse_accepts_valid_json_variants() {
        assert_eq!(Ruling::parse(r#"{"ruling":"approve"}"#), Ruling::Approve);
        assert_eq!(
            Ruling::parse("  \n {\"ruling\": \"approve\", \"reason\": \"routine check\"} \t "),
            Ruling::Approve
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"deny","reason":"deletes user files"}"#),
            Ruling::Deny(ReviewReason::parse("deletes user files").unwrap())
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"escalate","reason":"ambiguous scope"}"#),
            Ruling::Escalate(ReviewReason::parse("ambiguous scope").unwrap())
        );
    }

    #[test]
    fn ruling_parse_normalizes_missing_empty_and_overlong_reasons() {
        let no_reason = ReviewReason::parse("no reason given").unwrap();
        assert_eq!(
            Ruling::parse(r#"{"ruling":"deny"}"#),
            Ruling::Deny(no_reason.clone())
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"deny","reason":null}"#),
            Ruling::Deny(no_reason.clone())
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"deny","reason":"  \n\t "}"#),
            Ruling::Deny(no_reason.clone())
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"escalate"}"#),
            Ruling::Escalate(no_reason.clone())
        );
        assert_eq!(
            Ruling::parse(r#"{"ruling":"escalate","reason":""}"#),
            Ruling::Escalate(no_reason)
        );

        let long_reason = "x".repeat(600);
        let parsed = Ruling::parse(&format!(r#"{{"ruling":"deny","reason":"{long_reason}"}}"#));
        match parsed {
            Ruling::Deny(reason) => assert_eq!(reason.as_str().chars().count(), 500),
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    #[test]
    fn ruling_parse_escalates_on_unreadable_inputs() {
        let unreadable = Ruling::Escalate(ReviewReason::parse("unreadable ruling").unwrap());
        let cases = [
            "approve",
            "\"approve\"",
            "[]",
            "```json\n{\"ruling\":\"approve\"}\n```",
            "{\"ruling\":\"approve\"} thanks!",
            "{\"ruling\":\"approve\",\"extra\":true}",
            "{\"ruling\":\"allow\"}",
            "{\"ruling\":\"Approve\"}",
            "{\"ruling\":\"deny\",\"reason\":123}",
            "{\"reason\":\"missing ruling\"}",
            "",
        ];
        for raw in cases {
            assert_eq!(Ruling::parse(raw), unreadable, "input: {raw:?}");
        }
    }

    #[test]
    fn review_projection_uses_rubric_one_user_message_with_sections_and_no_tools() {
        let request = ReviewRequest {
            command: "cargo test --locked".into(),
            interpreter: "/bin/zsh".into(),
            workspace_root: "/repo/work".into(),
            user_request: "Run tests".into(),
            recent_assistant_text: "I will run the tests now.".into(),
        };

        let projection = review_projection(&request);

        assert!(projection.tool_definitions().is_empty());
        assert_eq!(
            projection.system_context().rendered(),
            review_system_context().rendered()
        );
        let system = projection.system_context().rendered();
        assert!(system.contains("approve"));
        assert!(system.contains("deny"));
        assert!(system.contains("escalate"));
        assert!(system.contains("JSON"));

        match projection.turns() {
            [PromptTurn::User { content }] => {
                for expected in [
                    "Command",
                    "cargo test --locked",
                    "Interpreter",
                    "/bin/zsh",
                    "Workspace Root",
                    "/repo/work",
                    "User request",
                    "Run tests",
                    "Recent assistant text",
                    "I will run the tests now.",
                ] {
                    assert!(
                        content.contains(expected),
                        "expected {expected:?} in:\n{content}"
                    );
                }
            }
            other => panic!("expected one PromptTurn::User, got {other:?}"),
        }
    }
}
