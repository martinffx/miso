//! Why a request changed nothing, kept with the request in the Session Log.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Why a request changed nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum Rejection {
    #[error("the call was already approved, denied or settled")]
    AlreadyDecided,
    #[error("no call with that id is waiting for a decision")]
    NotWaiting,
    #[error("the call offers no rules to remember, or the session refused them")]
    RulesRefused,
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
    #[error("the model switch was cancelled")]
    SwitchCancelled,
    #[error("{0}")]
    SwitchFailed(String),
    #[error("unsupported mode '{0}'")]
    UnknownMode(String),
    #[error("no config is loaded")]
    ConfigMissing,
    #[error("{key} is set by {var} and cannot be saved")]
    ConfigLocked { key: String, var: String },
    #[error("finish or stop the current turn first")]
    NotIdle,
    #[error("provider switching is unavailable")]
    ProviderUnavailable,
    #[error("a provider switch is in progress")]
    SwitchInProgress,
    #[error("that child is not waiting for this command")]
    ChildNotWaiting,
    #[error("the turn has moved on")]
    TurnMoved,
    /// A reply to a question that was refused or failed validation.
    #[error("{0}")]
    QuestionFailed(String),
    #[error("no Session with that id is owned here")]
    UnknownSession,
    #[error("{0}")]
    AutoApprovalUnavailable(String),
    #[error("{0} Subagents are running, the limit in agents.max_concurrent")]
    SubagentLimit(usize),
    #[error("the agent definition '{0}' is missing")]
    DefinitionMissing(String),
    /// A message the Subagent could not take up: it could not be restarted, or it was stopped.
    #[error("{0}")]
    DeliveryFailed(String),
    /// A built-in the Daemon answers reached the Agent.
    #[error("/{0} is answered by the Daemon, not the Agent")]
    NeedsDaemon(String),
}

impl From<crate::protocol::SubmissionError> for Rejection {
    fn from(error: crate::protocol::SubmissionError) -> Self {
        use crate::protocol::SubmissionError;
        match error {
            SubmissionError::Blank => Self::Blank,
            SubmissionError::TooLarge => Self::TooLarge,
            SubmissionError::SkillBlocked(name) => Self::SkillBlocked(name),
            SubmissionError::SkillNotUserInvocable(name) => Self::SkillNotUserInvocable(name),
            SubmissionError::BuiltinTakesNoArguments(name) => Self::BuiltinTakesNoArguments(name),
        }
    }
}
