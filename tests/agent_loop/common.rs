use async_stream::stream as async_stream;
use chrono::{Duration, Utc};
use futures::StreamExt;
use futures::stream;
use miso::agent::live_session::{FlushHandle, LiveSession, SessionView, StartupSessionMode};
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{AgentError, Command, DecisionRejection};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::types::{
    CallSettings, ItemId, PromptFailure, PromptKey, Session, ToolItemStatus, Turn, TurnStatus,
    UserMessage, UserTurnStatus,
};
use miso::config::ToolLimits;
use miso::identity::Same;
use miso::instructions::InstructionSet;
use miso::project::Project;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderEvent, StopReason};
use miso::session_store::{SessionRecord, SessionStore};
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
