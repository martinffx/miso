use crate::common::*;
use miso::agent::live_session::{LiveSession, StartupSessionMode};
use miso::agent::loop_task::{agent_task_with_modes, agent_task_with_modes_and_shell};
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{Command, Decision};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::types::{CallSettings, ToolItemStatus, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::{fs, path::PathBuf};
use uuid::Uuid;

#[path = "tool_lifecycle/shell_decisions.rs"]
mod shell_decisions;
#[path = "tool_lifecycle/shell_execution.rs"]
mod shell_execution;
#[path = "tool_lifecycle/shell_settlement.rs"]
mod shell_settlement;
#[path = "tool_lifecycle/tool_call_streaming.rs"]
mod tool_call_streaming;
#[path = "tool_lifecycle/workspace_tools.rs"]
mod workspace_tools;
