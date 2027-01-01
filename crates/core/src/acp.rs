//! Operations on an external agent. Wire types belong to the ACP client.

use crate::types::{AcpSessionId, RuntimeCapabilities};
use std::future::Future;
use std::pin::Pin;

/// What the external agent confirmed before the first prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub session_id: AcpSessionId,
    pub capabilities: RuntimeCapabilities,
}

/// Ordered, SDK-independent output of the current prompt.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Text(String),
    Thought(String),
    Activity(crate::types::ActivityUpdate),
}

/// The Agent owns one client for the lifetime of an external Session.
pub trait AcpClient: Send {
    fn conversation(&self) -> &Conversation;
    /// Send only this turn's input on the bound conversation.
    fn prompt(
        &mut self,
        text: String,
        updates: tokio::sync::mpsc::Sender<Update>,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}
