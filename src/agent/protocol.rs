use crate::agent::types::event::Rejection;
use crate::agent::types::{
    ApprovalNote, AssistantTurnUpdateError, ItemId, ToolItemUpdateError, TurnId, UserMessage,
    UserTurnUpdateError,
};
use crate::config::ModelId;
use crate::provider::types::ProviderError;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Correlates a Composer submission with its acceptance.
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

/// A Client-generated id on a Session-changing request, known for as long as the Live Session lives in this process (across `/new`); after a restart only
/// the reopened Session's ids are known, and an older id's `Accepted` seqs point into the previous
/// Session's log.
pub type RequestId = Uuid;

/// The Agent's answer to one request. A retry with the same `RequestId` gets this reply again.
///
/// A request addressed to a child Session is answered by that child's loop on its effect, or by
/// the root when the child is not running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The request took effect. `seqs` are the log lines the request committed, excluding the
    /// `Created` line when its commit created the log; empty when it changed nothing durable.
    Accepted {
        seqs: std::ops::RangeInclusive<crate::session_store::log::Seq>,
        /// What a submission became, for the Client that sent it; none for any other request,
        /// and none on a reply rebuilt from the log.
        outcome: Option<Outcome>,
    },
    /// The request changed nothing.
    Rejected { reason: Rejection },
    /// The request took effect in memory but the Session Log did not take it (a write failed).
    Failed { message: String },
}

/// Where the Agent sends a request's `Reply`: shareable and comparable by identity, so a
/// `Command` can stay `Clone + Eq`. Only the first send is delivered.
#[derive(Debug, Clone)]
pub struct ReplySender(Arc<Mutex<Option<oneshot::Sender<Reply>>>>);

impl ReplySender {
    pub fn channel() -> (Self, oneshot::Receiver<Reply>) {
        let (sender, receiver) = oneshot::channel();
        (Self(Arc::new(Mutex::new(Some(sender)))), receiver)
    }

    pub(crate) fn send(&self, reply: Reply) {
        let sender = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(sender) = sender {
            // The Client may have stopped waiting.
            let _ = sender.send(reply);
        }
    }
}

impl PartialEq for ReplySender {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ReplySender {}

/// A message sent to the Agent: a request, or the in-process shutdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// A Session-changing request that a retry can repeat safely: the Agent commits the action's
    /// effect under `request_id` and sends one `Reply`; a known id gets its first reply again and
    /// the Session is untouched. `session_id` names the target Session: the root's id for a root
    /// action, a child's for an action addressed to that child.
    Request {
        request_id: RequestId,
        session_id: Uuid,
        reply: ReplySender,
        action: Action,
    },
    /// Persist state and shut the agent down gracefully.
    Shutdown,
}

impl Command {
    /// A request for `action` on Session `session_id` under a fresh Request Id, whose reply
    /// nobody waits for.
    pub fn request(session_id: Uuid, action: Action) -> Self {
        let (reply, _) = ReplySender::channel();
        Self::Request {
            request_id: Uuid::new_v4(),
            session_id,
            reply,
            action,
        }
    }
}

/// What a request asks of its target Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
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
    /// Stop the turn `turn_id`. The Session's latest turn is the only one that can be stopped; a
    /// Cancel naming an earlier one is `Rejected{TurnMoved}` and changes nothing.
    Cancel {
        turn_id: TurnId,
    },
    /// Update the active session model for future provider calls. Another provider is switched
    /// to only while the Agent is idle, and the switch can fail.
    SetModel(ModelId),
    /// Update the active prompt Mode for future provider calls.
    SetMode(String),
    /// Add shell Permission Rules to the root Session ("don't ask again"). Only the root
    /// Session stores rules, whichever agent's approval prompted the request.
    AddSessionShellRules(Vec<crate::agent::shell_permissions::PermissionRule>),
    /// Remove exactly one shell Permission Rule from the root Session.
    RemoveSessionShellRule(crate::agent::shell_permissions::PermissionRule),
    /// Save one setting to `miso.toml`. The Agent refuses a setting an environment variable locks.
    SetSetting(crate::config::Setting),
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
    pub status: crate::auth::CredentialStatus,
    /// The provider the active Model ID names.
    pub current: bool,
}

/// A built-in the Agent executes or relays instead of creating a User Turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builtin {
    OpenPicker(UiPicker),
    /// `/provider`: the Agent answers with the Providers picker, or refuses mid-turn.
    /// Never acknowledged as itself.
    ChooseProvider,
    /// `/config`: open the Config Panel. Carries the Provider list the panel shows, as the
    /// Providers picker does. Not a picker: it is a mounted panel with its own keys.
    OpenConfig(Vec<ProviderEntry>),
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

/// What an accepted submission became, or what a Cancel restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Ordinary input or a Skill request, enqueued as a User Turn.
    UserTurn,
    /// `/clear`: the Agent replaced the Session.
    NewSession,
    /// `/quit`: the UI exits.
    Exit,
    /// `/provider`: open the Providers picker.
    Providers(Vec<ProviderEntry>),
    /// `/config`: open the Config Panel with the Provider list it shows.
    Config(Vec<ProviderEntry>),
    // T9 resolves these two in the Client and deletes them.
    /// A built-in picker other than Providers.
    Picker(UiPicker),
    /// Open the Permissions panel.
    Permissions,
    /// A Cancel restored these User Turns' input: only the Client that cancelled inserts them.
    Restored { turn_ids: Vec<TurnId> },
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

impl From<ToolItemUpdateError> for AgentError {
    fn from(err: ToolItemUpdateError) -> Self {
        Self::Other(
            match err {
                ToolItemUpdateError::NoActiveAssistantTurn => {
                    "tool responses require a paused assistant turn"
                }
                ToolItemUpdateError::UnknownToolItem => "unknown tool item",
                ToolItemUpdateError::RunningToolItem => {
                    "running tool item cannot accept a response"
                }
                ToolItemUpdateError::TerminalToolItem => {
                    "terminal tool item cannot accept a response"
                }
                ToolItemUpdateError::InvalidToolStatus => {
                    "tool item cannot transition to that status"
                }
            }
            .to_string(),
        )
    }
}

impl From<AssistantTurnUpdateError> for AgentError {
    fn from(err: AssistantTurnUpdateError) -> Self {
        Self::Other(format!("assistant turn update failed: {err:?}"))
    }
}

impl From<UserTurnUpdateError> for AgentError {
    fn from(err: UserTurnUpdateError) -> Self {
        Self::Other(format!("user turn update failed: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::types::ProviderError;

    #[test]
    fn command_variants_exist() {
        let _ = Action::SubmitComposer {
            submission_id: Uuid::nil(),
            text: "/help".to_string(),
        };
        let _ = Action::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: UserMessage::new("hello"),
        };
        let _ = Action::ToolApproval {
            tool_item_id: Uuid::nil(),
            decision: Decision::Approve { note: None },
        };
        let _ = Action::Cancel {
            turn_id: Uuid::nil(),
        };
        let _ = Action::SetModel(ModelId::from_legacy(
            crate::config::ProviderKind::OpenAi,
            "gpt-test",
        ));
        let _ = Action::SetMode("plan".to_string());
        let _ = Action::SetSetting(crate::config::Setting::Theme("dracula".to_string()));
        let rule =
            crate::agent::shell_permissions::PermissionRule::try_from("ls *".to_owned()).unwrap();
        let _ = Action::AddSessionShellRules(vec![rule.clone()]);
        let _ = Action::RemoveSessionShellRule(rule);
        let (reply, _receiver) = ReplySender::channel();
        let _ = Command::Request {
            request_id: Uuid::nil(),
            session_id: Uuid::nil(),
            reply,
            action: Action::Cancel {
                turn_id: Uuid::nil(),
            },
        };
        let _ = Command::Shutdown;
    }

    #[test]
    fn tool_response_command_is_distinct_from_submission() {
        assert_ne!(
            Action::SubmitComposer {
                submission_id: Uuid::nil(),
                text: "hello".into(),
            },
            Action::ToolResponse {
                tool_item_id: Uuid::nil(),
                response: UserMessage::new("hello"),
            }
        );
    }

    #[test]
    fn tool_response_command_carries_target_tool_item_id() {
        let command = Action::ToolResponse {
            tool_item_id: Uuid::nil(),
            response: UserMessage::new("hello"),
        };

        let Action::ToolResponse {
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
