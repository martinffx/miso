use thiserror::Error;

/// The invariant error of a Session: raised when a Session is parsed from a record and by the
/// live transitions that keep it valid.
#[derive(Debug, Error)]
pub enum SessionValidationError {
    #[error("the saved model belongs to another ACP profile")]
    RuntimeProviderMismatch,
    #[error("invalid checklist: {0}")]
    InvalidTodos(&'static str),
    #[error("turn timestamps are invalid")]
    InvalidTurnTimestamps,
    #[error("session contains multiple pending user turns")]
    MultiplePendingUserTurns,
    #[error("session contains multiple active assistant turns")]
    MultipleActiveAssistantTurns,
    #[error("provider tool correlation IDs must be paired")]
    UnpairedToolCorrelation,
    #[error("provider tool correlation IDs must be unique within an assistant turn")]
    DuplicateToolCorrelation,
    #[error(
        "tool item lifecycle is invalid: a provider call that ran needs canonical arguments, a \
         denied call needs an approval gate, a call that never left its approval prompt can only \
         be cancelled or failed, and no tool item may be open inside a terminal assistant turn"
    )]
    InvalidToolLifecycle,
    #[error("user-owned tool items must be completed read or skill results with a call ID")]
    InvalidUserToolItem,
    #[error("invalid shell permission rules: {0}")]
    InvalidShellRules(String),
}
