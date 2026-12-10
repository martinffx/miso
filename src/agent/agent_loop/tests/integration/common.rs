use crate::agent::agent_loop::harness::follower::Follower;
pub(crate) use crate::agent::agent_loop::{LoopConfig, run_agent_loop};
use crate::agent::live_session::attach::FeedHandle;
use crate::agent::live_session::{FlushHandle, LiveSession, StartupSessionMode};
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::protocol::{Action, AgentError, Command};
use crate::agent::shell::ShellOutputChunk;
use crate::agent::tools::workspace_tools;
use crate::agent::types::{
    CallSettings, ItemId, Session, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurnStatus,
};
use crate::config::ToolLimits;
use crate::identity::Same;
use crate::project::Project;
use crate::prompt::{PromptMode, PromptModeRegistry};
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderEvent, StopReason};
pub(crate) use crate::session_store::seed_record;
use crate::session_store::{SessionStore, StoredSession};
use async_stream::stream as async_stream;
use chrono::{Duration, Utc};
use futures::StreamExt;
use futures::stream;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

mod fakes;
pub(crate) use fakes::*;
mod builders;
pub(crate) use builders::*;
mod published;
pub(crate) use published::*;
mod shell;
pub(crate) use shell::*;
mod waiting;
pub(crate) use waiting::*;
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
    ) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
        self.request_to(self.root, action)
    }

    /// Like `request`, addressed to Session `session_id`.
    pub(crate) fn request_to(
        &self,
        session_id: Uuid,
        action: Action,
    ) -> tokio::sync::oneshot::Receiver<crate::agent::protocol::Reply> {
        let (reply, receiver) = crate::agent::protocol::ReplySender::channel();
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
