use async_stream::stream as async_stream;
use chrono::{Duration, Utc};
use futures::StreamExt;
use futures::stream;
pub(crate) use miso::agent::agent_loop::{LoopConfig, run_agent_loop};
use miso::agent::live_session::{FlushHandle, LiveSession, SessionView, StartupSessionMode};
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{Action, AgentError, Command};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::tools::workspace_tools;
use miso::agent::types::{
    CallSettings, ItemId, Session, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurnStatus,
};
use miso::config::ToolLimits;
use miso::identity::Same;
use miso::project::Project;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderEvent, StopReason};
pub(crate) use miso::session_store::seed_record;
use miso::session_store::{SessionStore, StoredSession};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[path = "common/fakes.rs"]
mod fakes;
pub(crate) use fakes::*;
#[path = "common/builders.rs"]
mod builders;
pub(crate) use builders::*;
#[path = "common/published.rs"]
mod published;
pub(crate) use published::*;
#[path = "common/shell.rs"]
mod shell;
pub(crate) use shell::*;
#[path = "common/waiting.rs"]
mod waiting;
pub(crate) use waiting::*;
#[path = "common/turn_views.rs"]
mod turn_views;
pub(crate) use turn_views::*;

/// The sending half of a loop's command channel, addressed to its own Session: every action
/// goes out as a request with a fresh id and no reader for its reply.
#[derive(Clone)]
pub(crate) struct RootCommands {
    root: Uuid,
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
}

impl RootCommands {
    pub(crate) fn send(&self, action: Action) -> Result<(), String> {
        self.send_command(Command::request(self.root, action))
    }

    /// Like `send`, returning the receiver of the request's reply.
    pub(crate) fn request(
        &self,
        action: Action,
    ) -> tokio::sync::oneshot::Receiver<miso::agent::protocol::Reply> {
        self.request_to(self.root, action)
    }

    /// Like `request`, addressed to Session `session_id`.
    pub(crate) fn request_to(
        &self,
        session_id: Uuid,
        action: Action,
    ) -> tokio::sync::oneshot::Receiver<miso::agent::protocol::Reply> {
        let (reply, receiver) = miso::agent::protocol::ReplySender::channel();
        self.send_command(Command::Request {
            request_id: Uuid::new_v4(),
            session_id,
            reply,
            action,
        })
        .unwrap();
        receiver
    }

    /// Sends `action` to Session `session_id`, such as the Session `/clear` replaced the root with.
    pub(crate) fn send_to(&self, session_id: Uuid, action: Action) -> Result<(), String> {
        self.send_command(Command::request(session_id, action))
    }

    pub(crate) fn send_command(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|error| error.to_string())
    }
}

/// A command channel for the loop of Session `root`.
pub(crate) fn root_channel(
    root: Uuid,
) -> (RootCommands, tokio::sync::mpsc::UnboundedReceiver<Command>) {
    let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
    (RootCommands { root, commands }, receiver)
}
