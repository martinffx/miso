use crate::agent::shell::ShellOutputChunk;
use crate::agent::types::{ItemId, Session, UserMessage};
use crate::provider::types::ProviderError;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Awaiting,
    Approved,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalCall {
    pub tool_item_id: ItemId,
    pub command: String,
    pub timeout_ms: u64,
    pub decision: ApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ApprovalBatch {
    pub calls: Vec<ApprovalCall>,
    pub workspace_root: String,
    pub shell: String,
}

/// Commands sent from the UI to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Append ordinary user input and wake the loop.
    Enqueue(UserMessage),
    /// Answer a tool or assistant user-input request explicitly.
    ToolResponse {
        tool_item_id: ItemId,
        response: UserMessage,
    },
    /// Decide one shell call in the current approval batch.
    ToolApproval {
        tool_item_id: ItemId,
        approved: bool,
    },
    /// Start the approved calls after every call in the batch has a decision.
    ExecuteApprovedTools,
    /// Abort the in-flight model call.
    Cancel,
    /// Persist state and shut the agent down gracefully.
    Shutdown,
    /// Replace the current session with a fresh empty one.
    NewSession,
    /// Update the active session model for future provider calls.
    SetModel(String),
    /// Update the active prompt Mode for future provider calls.
    SetMode(String),
    /// Load a different project-scoped session as the active session.
    SwitchSession(Uuid),
    // Approve(ApprovalId, Decision) is stubbed for v2
}

/// Events sent from the agent to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// The full session state, sent on every change.
    SessionSnapshot(Session),
    /// Latest bounded shell output tail for a running call. Never persisted.
    ShellOutput {
        tool_item_id: ItemId,
        chunks: Vec<ShellOutputChunk>,
    },
    /// Immutable Agent-owned facts for the current shell approval batch.
    ApprovalBatch(Option<ApprovalBatch>),
    /// The active runtime prompt Mode changed for future provider calls.
    ModeChanged(String),
    // ApprovalRequest is stubbed for v2
    /// Something went wrong.
    Error(AgentError),
}

/// Errors that can occur in the agent loop.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum AgentError {
    /// An error originating from the provider layer.
    #[error("Provider error: {0}")]
    Provider(#[from] ProviderError),
    /// An error related to configuration.
    #[error("Config error: {0}")]
    Config(String),
    /// A catch-all for unexpected errors.
    #[error("{0}")]
    Other(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::types::ProviderError;

    #[test]
    fn command_variants_exist() {
        let _ = Command::Enqueue(UserMessage::new("hello"));
        let _ = Command::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: UserMessage::new("hello"),
        };
        let _ = Command::ToolApproval {
            tool_item_id: Uuid::nil(),
            approved: true,
        };
        let _ = Command::ExecuteApprovedTools;
        let _ = Command::Cancel;
        let _ = Command::Shutdown;
        let _ = Command::NewSession;
        let _ = Command::SetModel("gpt-test".to_string());
        let _ = Command::SetMode("plan".to_string());
        let _ = Command::SwitchSession(Uuid::nil());
    }

    #[test]
    fn tool_response_command_is_distinct_from_enqueue() {
        assert_ne!(
            Command::Enqueue(UserMessage::new("hello")),
            Command::ToolResponse {
                tool_item_id: Uuid::nil(),
                response: UserMessage::new("hello"),
            }
        );
    }

    #[test]
    fn tool_response_command_carries_target_tool_item_id() {
        let command = Command::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: UserMessage::new("hello"),
        };

        let Command::ToolResponse {
            tool_item_id,
            response,
        } = command
        else {
            panic!("expected tool response command");
        };

        assert_eq!(tool_item_id, Uuid::nil());
        assert_eq!(response.content, "hello");
    }

    #[test]
    fn agent_event_variants_exist() {
        let _ = AgentEvent::SessionSnapshot(Session::default());
        let _ = AgentEvent::ShellOutput {
            tool_item_id: Uuid::nil(),
            chunks: vec![ShellOutputChunk::Stdout("output".to_string())],
        };
        let _ = AgentEvent::ModeChanged("plan".to_string());
        let _ = AgentEvent::ApprovalBatch(Some(ApprovalBatch {
            calls: vec![ApprovalCall {
                tool_item_id: Uuid::nil(),
                command: "pwd".to_string(),
                timeout_ms: 120_000,
                decision: ApprovalDecision::Awaiting,
            }],
            workspace_root: "/workspace".to_string(),
            shell: "/bin/sh".to_string(),
        }));
        let _ = AgentEvent::Error(AgentError::Other("test".to_string()));
    }

    #[test]
    fn agent_error_display() {
        let err = AgentError::Provider(ProviderError::Api {
            message: "api down".to_string(),
            status_code: Some(503),
            error_code: None,
        });
        assert_eq!(err.to_string(), "Provider error: API error: api down");
    }

    #[test]
    fn agent_error_from_provider() {
        let provider_err = ProviderError::Api {
            message: "bad request".to_string(),
            status_code: Some(400),
            error_code: None,
        };
        let agent_err: AgentError = provider_err.into();
        assert!(matches!(agent_err, AgentError::Provider(_)));
        assert_eq!(
            agent_err.to_string(),
            "Provider error: API error: bad request"
        );
    }
}
