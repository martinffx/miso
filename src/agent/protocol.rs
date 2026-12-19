pub use crate::agent::types::event::Rejection;
use crate::agent::types::{
    ApprovalNote, AssistantTurnUpdateError, ItemId, SkillRequest, ToolItemUpdateError, TurnId,
    UserMessage, UserTurnUpdateError,
};
use crate::config::ModelId;
use crate::provider::types::ProviderError;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Correlates a Composer submission with its acceptance.
pub type SubmissionId = Uuid;

/// Identifies a questionnaire independently of the currently displayed Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct QuestionId {
    pub session_id: Uuid,
    pub tool_item_id: ItemId,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuestionResponse {
    pub id: QuestionId,
    pub reply: crate::agent::question::QuestionReply,
}

/// A concise user-context preparation failure safe to send to the UI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PreparationFailure {
    pub token: String,
    pub reason: PreparationFailureReason,
}

/// The bounded set of preparation failures that may cross into the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// A Client-generated id on a Session-changing request, known for as long as the Live Session lives in this process (across `/new`); after a restart only
/// the reopened Session's ids are known, and an older id's `Accepted` seqs point into the previous
/// Session's log.
pub type RequestId = Uuid;

/// The Agent's answer to one request. A retry with the same `RequestId` gets this reply again.
///
/// A request addressed to a child Session is answered by that child's loop on its effect; the
/// root answers a Cancel to a child itself, and any request whose child is not running.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reply {
    /// The request took effect. `seqs` are the log lines the request committed, excluding the
    /// `Created` line when its commit created the log; empty when it changed nothing durable.
    Accepted {
        seqs: std::ops::RangeInclusive<crate::session_store::log::Seq>,
        /// What a submission became, or the turns a Cancel restored, for the Client that sent it;
        /// none for any other request, and none on a reply rebuilt from the log.
        outcome: Option<Outcome>,
    },
    /// The request changed nothing.
    Rejected { reason: Rejection },
    /// The request took effect in memory but its batch could not be appended to the Session Log.
    /// A refused request is `Rejected` even then.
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

/// What an Agent loop is sent: a request, a reload of its live resources, a message for a
/// Subagent, or the in-process shutdown. Only a request gets a `Reply`.
#[allow(private_interfaces)]
#[derive(Debug, Clone)]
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
    /// Swap in inputs re-read from disk for future turns and tool calls (`/reload`).
    Reload(Box<crate::agent::reload::RootReload>),
    /// A message another loop delivers to this Subagent; `Message::from` says how its text is
    /// read. It carries no Client reply: the delivering side learns what became of it from the
    /// coordinator, not from this loop.
    Deliver(Message),
    /// Persist state and shut the agent down gracefully.
    Shutdown,
}

/// A message sent to a Subagent. `from` says how its text is read there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: RequestId,
    pub text: String,
    pub from: Sender,
}

/// Who sent a message to a Subagent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sender {
    /// Main: plain text, so nothing in it is read as a command or a File Reference.
    Main,
    /// The user, whose text the Subagent reads as the user's own: `@file` References and the
    /// Skill the user named are loaded there. Main resolved the text once, so the Skill arrives
    /// parsed.
    User { skill: Option<SkillRequest> },
    /// The user's `!cmd`: `Message::text` is a command to run as a User Shell Call, never read
    /// as input.
    UserShellCall,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    QuestionResponse(QuestionResponse),
    /// Submit exactly what the Composer held; the Agent decides what it means.
    SubmitComposer {
        submission_id: SubmissionId,
        text: String,
    },
    /// Run `command` as a User Shell Call. The Agent never parses `!`: the Client has already
    /// decided this is a shell command.
    SubmitShell {
        submission_id: SubmissionId,
        command: String,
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
    /// Stops the active work. Accepted when `turn_id` is the latest turn, or when only User Turns
    /// and a running Assistant Turn followed it (work the Client had not seen); a Cancel whose
    /// turn was followed by finished work is `Rejected{TurnMoved}` and changes nothing.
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
    /// Remove exactly one MCP Rule from the root Session. A Config MCP Rule is not stored there,
    /// so it cannot be removed.
    RemoveSessionMcpRule(crate::agent::mcp_permissions::McpRule),
    /// Change one MCP server of this root Session. It happens between turns. A name the root does
    /// not have, or a server that is disabled, changes nothing.
    McpServer {
        name: crate::agent::mcp_permissions::ServerName,
        change: McpServerChange,
    },
    /// Turn Yolo Mode on or off for the root Session: shell calls the Agent cannot read or that
    /// leave the workspace are refused, and every other shell call runs without asking, except that
    /// a command whose program word is a path outside the workspace goes through the rules and
    /// may prompt. MCP calls run without a prompt. Only the user sends it; a Subagent cannot.
    SetYolo(bool),
    /// Save one setting to `miso.toml`. The Agent refuses a setting an environment variable locks.
    SetSetting(crate::config::Setting),
    /// Turn automated review of waiting approvals on or off for this root Session.
    SetAutoApproval(bool),
    // Approve(ApprovalId, Decision) is stubbed for v2
}

/// What `Action::McpServer` does to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpServerChange {
    /// Close the connection and start the server again with the definition the Session holds.
    Reconnect,
}

/// What the user decides for one waiting call. The optional note is delivered to the model.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Decision {
    Approve {
        note: Option<ApprovalNote>,
    },
    Deny {
        note: Option<ApprovalNote>,
    },
    /// Approve, and also allow the rules the call stands for in this session and its Subagent
    /// Runs: a shell call's offered rules (`ShellApproval::offer`), or for an MCP call exactly its
    /// `server/tool`. The rules travel with the call, not with the command.
    Remember {
        note: Option<ApprovalNote>,
    },
}

/// One provider with its credential status: plain data the Client lists in its Providers picker
/// and Config Panel; the UI never sees `crate::provider`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderStatus {
    pub kind: crate::config::ProviderId,
    pub status: crate::auth::CredentialStatus,
    /// The provider the active Model ID names.
    pub current: bool,
}

/// A built-in the Agent executes instead of creating a User Turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builtin {
    /// `/provider`: the Agent answers with the provider list, or refuses mid-turn.
    ChooseProvider,
    /// `/config`: the Agent answers with the provider list the Config Panel shows.
    OpenConfig,
    NewSession,
    Exit,
    /// A built-in resolved in the Client (`/help`, `/model`, `/theme`, `/mode`, `/agents`,
    /// `/permissions`, `/auto`, a bare `/`). A Client resolves it itself; one sent here
    /// changes nothing.
    ClientOnly,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Outcome {
    /// Ordinary input or a Skill request, enqueued as a User Turn.
    UserTurn,
    /// `/clear`: the Agent replaced the Session. The Daemon names the root it opened for the
    /// caller in `session_id`; the loop records `None`.
    NewSession { session_id: Option<Uuid> },
    /// `/quit`: the UI exits.
    Exit,
    /// `/provider`: the providers the Client lists in its Providers picker.
    Providers(Vec<ProviderStatus>),
    /// `/config`: the providers the Client's Config Panel shows.
    Config(Vec<ProviderStatus>),
    /// A Cancel restored these User Turns' input, named for the Client that cancelled.
    Restored { turn_ids: Vec<TurnId> },
}

/// Errors that can occur in the agent loop.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
        let _ = Action::SubmitShell {
            submission_id: Uuid::nil(),
            command: "ls".to_string(),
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
            crate::config::ProviderId::new("openai").unwrap(),
            "gpt-test",
        ));
        let _ = Action::SetMode("plan".to_string());
        let _ = Action::SetSetting(crate::config::Setting::Theme("dracula".to_string()));
        let _ = Action::SetAutoApproval(true);
        let _ = Action::SetAutoApproval(false);
        let rule =
            crate::agent::shell_permissions::PermissionRule::try_from("ls *".to_owned()).unwrap();
        let _ = Action::AddSessionShellRules(vec![rule.clone()]);
        let _ = Action::RemoveSessionShellRule(rule);
        let _ = Action::RemoveSessionMcpRule(
            crate::agent::mcp_permissions::McpRule::try_from("docs/search".to_owned()).unwrap(),
        );
        let _ = Action::McpServer {
            name: "docs".to_owned().try_into().unwrap(),
            change: McpServerChange::Reconnect,
        };
        let _ = Action::SetYolo(true);
        let (reply, _receiver) = ReplySender::channel();
        let _ = Command::Request {
            request_id: Uuid::nil(),
            session_id: Uuid::nil(),
            reply,
            action: Action::Cancel {
                turn_id: Uuid::nil(),
            },
        };
        let _ = Command::Deliver(Message {
            id: Uuid::nil(),
            text: "hello".into(),
            from: Sender::User { skill: None },
        });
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

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::agent::question::QuestionReply;
    use crate::config::{ProviderId, Setting};
    use serde::{Serialize, de::DeserializeOwned};
    use std::fmt::Debug;

    fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: T) {
        let wire = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<T>(&wire).unwrap(), value, "{wire}");
    }

    fn status() -> ProviderStatus {
        ProviderStatus {
            kind: ProviderId::new("openrouter").unwrap(),
            status: crate::auth::CredentialStatus::Missing {
                hint: "set a key".into(),
            },
            current: true,
        }
    }

    fn note() -> Option<ApprovalNote> {
        Some(ApprovalNote::parse("go ahead").unwrap())
    }

    #[test]
    fn question_and_preparation_types_round_trip() {
        let id = QuestionId {
            session_id: Uuid::new_v4(),
            tool_item_id: Uuid::new_v4(),
        };
        round_trip(id);
        round_trip(QuestionResponse {
            id,
            reply: QuestionReply::Declined {},
        });
        round_trip(PreparationFailure {
            token: "@missing.md".into(),
            reason: PreparationFailureReason::MissingFile,
        });
    }

    #[test]
    fn decisions_round_trip() {
        round_trip(Decision::Approve { note: note() });
        round_trip(Decision::Deny { note: None });
        round_trip(Decision::Remember { note: note() });
    }

    #[test]
    fn provider_status_round_trips() {
        round_trip(status());
        round_trip(ProviderStatus {
            kind: ProviderId::new("acme").unwrap(),
            ..status()
        });
    }

    #[test]
    fn a_provider_status_with_any_provider_name_round_trips() {
        for kind in ["acme", "gateway.example", "openai_oauth"] {
            let status: ProviderStatus = serde_json::from_value(serde_json::json!({
                "kind": kind,
                "status": "Available",
                "current": true,
            }))
            .expect("any Provider Profile name must deserialize");
            round_trip(status);
        }
    }

    #[test]
    fn outcomes_round_trip() {
        round_trip(Outcome::UserTurn);
        round_trip(Outcome::NewSession { session_id: None });
        round_trip(Outcome::NewSession {
            session_id: Some(Uuid::new_v4()),
        });
        round_trip(Outcome::Exit);
        round_trip(Outcome::Providers(vec![status()]));
        round_trip(Outcome::Config(vec![status()]));
        round_trip(Outcome::Restored {
            turn_ids: vec![Uuid::new_v4()],
        });
    }

    #[test]
    fn replies_round_trip() {
        round_trip(Reply::Accepted {
            seqs: 3..=5,
            outcome: Some(Outcome::NewSession {
                session_id: Some(Uuid::nil()),
            }),
        });
        round_trip(Reply::Accepted {
            seqs: 7..=7,
            outcome: None,
        });
        round_trip(Reply::Rejected {
            reason: Rejection::TurnMoved,
        });
        round_trip(Reply::Failed {
            message: "disk full".into(),
        });
    }

    #[test]
    fn actions_round_trip() {
        let rule =
            crate::agent::shell_permissions::PermissionRule::try_from("ls *".to_owned()).unwrap();
        for action in [
            Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "hello".into(),
            },
            Action::SubmitShell {
                submission_id: Uuid::new_v4(),
                command: "git status".into(),
            },
            Action::AcknowledgeRestoration {
                session_id: Uuid::new_v4(),
                turn_ids: vec![Uuid::new_v4()],
            },
            Action::ToolResponse {
                tool_item_id: Uuid::new_v4(),
                response: UserMessage::new("yes"),
            },
            Action::ToolApproval {
                tool_item_id: Uuid::new_v4(),
                decision: Decision::Deny { note: note() },
            },
            Action::Cancel {
                turn_id: Uuid::new_v4(),
            },
            Action::SetModel(ModelId::from_legacy(
                ProviderId::new("openai").unwrap(),
                "gpt-test",
            )),
            Action::SetMode("plan".into()),
            Action::AddSessionShellRules(vec![rule.clone()]),
            Action::RemoveSessionShellRule(rule),
            Action::RemoveSessionMcpRule(
                crate::agent::mcp_permissions::McpRule::try_from("docs/search".to_owned()).unwrap(),
            ),
            Action::McpServer {
                name: "docs".to_owned().try_into().unwrap(),
                change: McpServerChange::Reconnect,
            },
            Action::SetYolo(true),
            Action::SetYolo(false),
            Action::SetSetting(Setting::Theme("dracula".into())),
            Action::SetAutoApproval(true),
            Action::SetAutoApproval(false),
        ] {
            round_trip(action);
        }
    }

    #[test]
    fn agent_errors_round_trip() {
        round_trip(AgentError::Config("bad".into()));
        round_trip(AgentError::Other("oops".into()));
        round_trip(AgentError::Provider(ProviderError::Network {
            message: "reset".into(),
            retryable: true,
        }));
    }

    #[test]
    fn an_unknown_action_is_rejected() {
        assert!(serde_json::from_str::<Action>(r#"{"Explode":{}}"#).is_err());
    }

    #[test]
    fn an_mcp_server_action_with_a_bad_name_or_an_unknown_change_is_rejected() {
        for wire in [
            r#"{"McpServer":{"name":"a__b","change":"Reconnect"}}"#,
            r#"{"McpServer":{"name":"docs","change":"Explode"}}"#,
        ] {
            assert!(serde_json::from_str::<Action>(wire).is_err(), "{wire}");
        }
        assert!(
            serde_json::from_str::<Action>(r#"{"McpServer":{"name":"docs","change":"Reconnect"}}"#)
                .is_ok()
        );
    }

    #[test]
    fn an_unknown_reply_is_rejected() {
        assert!(serde_json::from_str::<Reply>(r#"{"Maybe":{}}"#).is_err());
    }

    #[test]
    fn an_unknown_outcome_is_rejected() {
        assert!(serde_json::from_str::<Outcome>(r#""Teleport""#).is_err());
    }

    #[test]
    fn an_unknown_decision_is_rejected() {
        assert!(serde_json::from_str::<Decision>(r#"{"Shrug":{"note":null}}"#).is_err());
    }

    #[test]
    fn an_unknown_agent_error_is_rejected() {
        assert!(serde_json::from_str::<AgentError>(r#"{"Panic":"x"}"#).is_err());
    }

    #[test]
    fn an_unknown_preparation_failure_reason_is_rejected() {
        assert!(serde_json::from_str::<PreparationFailureReason>(r#""Haunted""#).is_err());
    }
}
