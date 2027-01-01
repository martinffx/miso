//! Operations on an external agent. Wire types belong to the ACP client.

use crate::types::{AcpSessionId, RuntimeCapabilities};
use std::future::Future;
use std::pin::Pin;
use tokio::sync::{mpsc, oneshot, watch};

/// One private launch offer for a Main. Never log the relay's environment.
pub struct Relay {
    pub executable: std::path::PathBuf,
    pub socket: std::path::PathBuf,
    pub secret: String,
    /// Dropping this sender revokes the listener and any authenticated connection.
    pub lease: oneshot::Sender<()>,
}

impl Relay {
    pub const COMMAND: &str = "delegation-relay";
    pub const KEY: &str = "MISO_DELEGATION_KEY";
}

/// The MCP SDK stays in miso-tools. One channel addresses exactly one Main.
pub struct Delegation {
    pub available: watch::Receiver<bool>,
    pub calls: mpsc::Receiver<DelegationCall>,
}

pub struct DelegationCall {
    pub id: String,
    pub arguments: serde_json::Value,
    /// Closure before the reply indicates cancellation or loss of the peer.
    pub reply: oneshot::Sender<Result<String, String>>,
}

/// What the external agent confirmed before the first prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub session_id: AcpSessionId,
    pub capabilities: RuntimeCapabilities,
}

/// An acknowledged cancellation leaves the conversation usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptEnd {
    Finished,
    Cancelled,
}

/// Ordered, SDK-independent output of the current prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Permission(crate::types::ExternalPermission),
    Withdraw(crate::types::ItemId),
    Text(String),
    Thought(String),
    Activity(crate::types::ActivityUpdate),
}

/// The Agent owns one client for the lifetime of an external Session.
pub trait AcpClient: Send + Sync {
    fn take_delegation(&mut self) -> Option<Delegation> {
        None
    }

    fn conversation(&self) -> &Conversation;
    /// Change the model only after confirmation on this same conversation.
    fn select_model<'a>(
        &'a mut self,
        model: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

    /// Send only this turn's input on the bound conversation.
    fn prompt(
        &self,
        text: String,
        updates: tokio::sync::mpsc::Sender<Update>,
    ) -> Pin<Box<dyn Future<Output = Result<PromptEnd, String>> + Send + '_>>;
    /// Resolve only a still-live request on this conversation.
    fn answer(
        &self,
        id: crate::types::ItemId,
        option: Option<String>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
    /// Withdraw unanswered choices and ask the external agent to stop.
    fn cancel(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}
