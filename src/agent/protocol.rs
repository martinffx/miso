use crate::agent::types::{ApprovalNote, ItemId, RestoredUserTurn, Session, TurnId, UserMessage};
use crate::config::ModelId;
use crate::provider::types::ProviderError;
use uuid::Uuid;

/// Correlates a Composer submission with its durable acceptance.
pub type SubmissionId = Uuid;

/// Identifies a questionnaire independently of the currently displayed Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QuestionId {
    pub session_id: Uuid,
    pub tool_item_id: ItemId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionResponse {
    pub id: QuestionId,
    pub reply: crate::agent::question::QuestionReply,
}

/// One-off question notifications. What is waiting is read from the session snapshot; this only
/// reports a reply that could not be applied, which leaves the question waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionEvent {
    Failed { id: QuestionId, error: AgentError },
}

/// A concise user-context preparation failure safe to send to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparationFailure {
    pub token: String,
    pub reason: PreparationFailureReason,
}

/// The bounded set of preparation failures that may cross into the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationFailureReason {
    UnknownSkill,
    InvalidSkill,
    SkillInvocationDisabled,
    SkillLoadFailed,
    InvalidPath,
    OutsideWorkspace,
    MissingFile,
    NotAFile,
    InvalidUtf8,
    TooLarge,
    ReadFailed,
    CallLimitExceeded,
    AggregateLimitExceeded,
}

// Existing file-reference callers share the generalized preparation contract.
pub type FileReferenceFailure = PreparationFailure;
pub type FileReferenceFailureReason = PreparationFailureReason;

/// Commands sent from the UI to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Route a command to its immutable runtime owner.
    SessionCommand {
        session_id: Uuid,
        command: Box<Command>,
    },
    QuestionResponse(QuestionResponse),
    /// Submit exactly what the Composer held; the Agent decides what it means.
    SubmitComposer {
        submission_id: SubmissionId,
        text: String,
    },
    /// Confirm that restored text was installed in the Composer.
    AcknowledgeRestoration {
        session_id: Uuid,
        turn_ids: Vec<TurnId>,
    },
    /// Answer a tool or assistant user-input request explicitly.
    ToolResponse {
        tool_item_id: ItemId,
        response: UserMessage,
    },
    /// Decide one waiting call: approving starts it, denying settles it.
    ToolApproval {
        tool_item_id: ItemId,
        decision: Decision,
    },
    /// Abort the in-flight model call.
    Cancel,
    /// Persist state and shut the agent down gracefully.
    Shutdown,
    /// Update the active session model for future provider calls. Another provider is switched
    /// to only while the Agent is idle, and the switch can fail.
    SetModel(ModelId),
    /// Update the active prompt Mode for future provider calls.
    SetMode(String),
    /// Add shell Permission Rules to the root Session ("don't ask again"). Unscoped: only the
    /// root Session stores rules, whichever agent's approval prompted the request.
    AddSessionShellRules(Vec<crate::agent::shell_permissions::PermissionRule>),
    /// Remove exactly one shell Permission Rule from the root Session.
    RemoveSessionShellRule(crate::agent::shell_permissions::PermissionRule),
    // Approve(ApprovalId, Decision) is stubbed for v2
}

/// What the user decides for one waiting call. The optional note is delivered to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Approve {
        note: Option<ApprovalNote>,
    },
    Deny {
        note: Option<ApprovalNote>,
    },
    /// Approve, and also allow the rules the call offers (`request.shell.offer`) for this
    /// session and its Subagent Runs. The rules travel with the call, not with the command.
    Remember {
        note: Option<ApprovalNote>,
    },
}

/// Why the agent did not apply a user's decision on a waiting call. The call keeps whatever state
/// it had, so the UI can offer it again or drop it as the next snapshot says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRejection {
    /// The call was already approved, denied or settled.
    AlreadyDecided,
    /// No call with that id is waiting for a decision, here or in any child.
    NotWaiting,
    /// The decision could not be saved, so it was not applied.
    SaveFailed,
    /// The call offers no rules to remember, or the session refused them (rule limit).
    RulesRefused,
}

/// The UI picker a built-in asks for.
// review-decision: UiPicker (including the UI-only Themes) lives in the Agent protocol — the Agent resolves all slash text, so the shared Agent/UI contract names the pickers it relays. Reconsider if a non-TUI client consumes the protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiPicker {
    Commands,
    Help,
    Models,
    Providers(Vec<ProviderEntry>),
    Themes,
    Modes,
    Agents,
}

/// One provider as the Provider Picker lists it; the UI never sees `crate::provider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry {
    pub provider: crate::config::ProviderKind,
    pub availability: ProviderAvailability,
    /// The provider the active Model ID names.
    pub current: bool,
}

/// Whether a provider's Credential can be used now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderAvailability {
    Available,
    /// No usable Credential; `hint` says how to add one.
    Missing {
        hint: String,
    },
}

/// A built-in the Agent executes or relays instead of creating a User Turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builtin {
    OpenPicker(UiPicker),
    /// `/provider`: the Agent answers with the Providers picker, or refuses mid-turn.
    /// Never acknowledged as itself.
    ChooseProvider,
    /// Open the Permissions panel. Not a picker: it is a mounted panel with its own keys.
    OpenPermissions,
    NewSession,
    Exit,
}

/// Why a Composer submission could not be resolved into input the Agent acts on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubmissionError {
    #[error("Message is empty")]
    Blank,
    #[error("{}", crate::input_limits::INPUT_LIMIT_ERROR)]
    TooLarge,
    #[error("Skill {0} has an invalid startup package")]
    SkillBlocked(String),
    #[error("Skill {0} does not allow user invocation")]
    SkillNotUserInvocable(String),
    #[error("/{0} takes no arguments")]
    BuiltinTakesNoArguments(String),
}

/// How the Agent accepted a submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptedSubmission {
    /// Ordinary input or a Skill request, durably stored as a User Turn.
    UserTurn,
    /// A built-in completed without creating a User Turn.
    Builtin(Builtin),
}

/// Events sent from the agent to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// Attribute an event to a runtime and its root ownership scope.
    SessionEvent {
        root_session_id: Uuid,
        session_id: Uuid,
        event: Box<AgentEvent>,
    },
    Question(QuestionEvent),
    /// The full session state, sent on every change.
    SessionSnapshot(Session),
    /// Latest bounded, ephemeral progress from any registered tool.
    ToolProgress {
        tool_item_id: ItemId,
        progress: crate::tool::context::ToolProgress,
    },
    /// The active runtime prompt Mode changed for future provider calls.
    ModeChanged(String),
    /// The submission was accepted: input was durably stored, or a built-in ran.
    SubmissionAccepted {
        submission_id: SubmissionId,
        accepted: AcceptedSubmission,
    },
    /// A submission could not be durably accepted.
    SubmissionFailed {
        submission_id: SubmissionId,
        error: AgentError,
    },
    /// Ordered text to restore after rejection, cancellation, or recovery.
    UserTurnsRestored {
        session_id: Uuid,
        turns: Vec<RestoredUserTurn>,
        failures: Vec<PreparationFailure>,
    },
    /// A manual decision on this call was not applied. Never sent for a decision a permission
    /// rule made.
    DecisionRejected {
        tool_item_id: ItemId,
        reason: DecisionRejection,
    },
    /// A child loop asks the root to store the rules its user-approved call offered. The root
    /// consumes it in `forward_child_event`; it never reaches the UI.
    RememberRules(Vec<crate::agent::shell_permissions::PermissionRule>),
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
    /// A Composer submission the Agent rejected.
    #[error(transparent)]
    Submission(#[from] SubmissionError),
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
        let _ = Command::SubmitComposer {
            submission_id: Uuid::nil(),
            text: "/help".to_string(),
        };
        let _ = Command::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: UserMessage::new("hello"),
        };
        let _ = Command::ToolApproval {
            tool_item_id: Uuid::nil(),
            decision: Decision::Approve { note: None },
        };
        let _ = Command::Cancel;
        let _ = Command::Shutdown;
        let _ = Command::SetModel(ModelId::from_legacy(
            crate::config::ProviderKind::OpenAi,
            "gpt-test",
        ));
        let _ = Command::SetMode("plan".to_string());
        let rule =
            crate::agent::shell_permissions::PermissionRule::try_from("ls *".to_owned()).unwrap();
        let _ = Command::AddSessionShellRules(vec![rule.clone()]);
        let _ = Command::RemoveSessionShellRule(rule);
    }

    #[test]
    fn tool_response_command_is_distinct_from_submission() {
        assert_ne!(
            Command::SubmitComposer {
                submission_id: Uuid::nil(),
                text: "hello".into(),
            },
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
        let _ = AgentEvent::ToolProgress {
            tool_item_id: Uuid::nil(),
            progress: crate::tool::context::ToolProgress {
                text: "output".into(),
                data: None,
            },
        };
        let _ = AgentEvent::ModeChanged("plan".to_string());
        let _ = AgentEvent::SubmissionAccepted {
            submission_id: Uuid::nil(),
            accepted: AcceptedSubmission::UserTurn,
        };
        let _ = AgentEvent::UserTurnsRestored {
            session_id: Uuid::nil(),
            turns: vec![RestoredUserTurn {
                turn_id: Uuid::nil(),
                items: vec!["hello".to_string()],
            }],
            failures: vec![FileReferenceFailure {
                token: "@missing.rs".to_string(),
                reason: FileReferenceFailureReason::MissingFile,
            }],
        };
        let _ = AgentEvent::UserTurnsRestored {
            session_id: Uuid::nil(),
            turns: vec![RestoredUserTurn {
                turn_id: Uuid::nil(),
                items: vec!["hello".to_string()],
            }],
            failures: vec![],
        };
        let _ = AgentEvent::Error(AgentError::Other("test".to_string()));
    }

    #[test]
    fn submission_acceptance_preserves_submission_id() {
        let submission_id = Uuid::new_v4();
        let event = AgentEvent::SubmissionAccepted {
            submission_id,
            accepted: AcceptedSubmission::UserTurn,
        };

        assert!(matches!(
            event,
            AgentEvent::SubmissionAccepted { submission_id: id, .. } if id == submission_id
        ));
    }

    #[test]
    fn rejection_carries_tokens_and_closed_reasons_without_file_content() {
        let failure = FileReferenceFailure {
            token: "@missing.rs".to_string(),
            reason: FileReferenceFailureReason::MissingFile,
        };
        let event = AgentEvent::UserTurnsRestored {
            session_id: Uuid::nil(),
            turns: vec![RestoredUserTurn {
                turn_id: Uuid::nil(),
                items: vec!["read @missing.rs".to_string()],
            }],
            failures: vec![failure.clone()],
        };

        assert!(matches!(
            event,
            AgentEvent::UserTurnsRestored { failures, .. } if failures == vec![failure]
        ));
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
