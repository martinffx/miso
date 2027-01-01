use super::decider::Decided;
use super::event::{ApplyError, SessionEvent, SessionField};
use super::{Session, SessionKind, SessionValidationError};
use crate::config::ProviderId;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// An external conversation ID. Preserve the agent's spelling across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct AcpSessionId(Arc<str>);

impl TryFrom<String> for AcpSessionId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.trim().is_empty() {
            return Err("empty ACP session ID");
        }
        Ok(Self(id.into()))
    }
}

impl AcpSessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Only the profile name and conversation identity survive the process.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SessionRuntime {
    #[default]
    Native,
    Acp {
        provider: ProviderId,
        session_id: AcpSessionId,
    },
}

impl SessionRuntime {
    pub(super) fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }
}

/// One choice offered by the CLI. Its scope belongs to the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalChoice {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalOption {
    pub id: String,
    pub name: String,
    pub kind: ExternalChoice,
}

/// The request id is local to Miso. A CLI may reuse its tool call id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPermission {
    pub id: super::ItemId,
    pub call_id: String,
    pub title: String,
    pub options: Vec<ExternalOption>,
}

/// What the current agent connection advertises for this conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    pub models: Vec<String>,
    pub current_model: Option<String>,
    pub resume: bool,
    pub load: bool,
    pub delegation: bool,
}

impl Session {
    pub fn runtime(&self) -> &SessionRuntime {
        &self.runtime
    }

    /// Bind an external conversation before recording the first turn.
    pub fn bind_acp(
        &self,
        provider: ProviderId,
        session_id: AcpSessionId,
    ) -> Result<Decided<()>, ApplyError> {
        let runtime = SessionRuntime::Acp {
            provider,
            session_id,
        };
        self.check_binding(&runtime)?;
        Ok(Decided::new(
            (),
            vec![SessionEvent::SessionSet(SessionField::Runtime(runtime))],
        ))
    }

    pub(super) fn check_binding(&self, runtime: &SessionRuntime) -> Result<(), ApplyError> {
        if !self.runtime.is_native() || runtime.is_native() || !self.turns.is_empty() {
            return Err(ApplyError::RuntimeAlreadySet);
        }
        runtime.check_provider(&self.kind)?;
        Ok(())
    }
}

impl SessionRuntime {
    pub(super) fn check_provider(&self, kind: &SessionKind) -> Result<(), SessionValidationError> {
        let Self::Acp { provider, .. } = self else {
            return Ok(());
        };
        let model = match kind {
            SessionKind::Root { model, .. } => model.as_ref(),
            SessionKind::Delegated(metadata) => metadata.model.as_ref(),
        };
        if model.is_some_and(|model| model.provider() != *provider) {
            return Err(SessionValidationError::RuntimeProviderMismatch);
        }
        Ok(())
    }
}
