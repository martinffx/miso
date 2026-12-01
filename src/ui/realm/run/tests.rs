use super::build::{RuntimeOpts, RuntimeParts};
use super::*;
use crate::agent::protocol::{Command, Decision, DecisionRejection, ProviderEntry};
use crate::agent::types::{
    AssistantTurn, AssistantTurnStatus, CallSettings, Item, PromptFailure, ReasoningItem,
    ReasoningItemStatus, ResponseItem, Session, ToolItem, ToolItemStatus, Turn, TurnStatus,
    UserMessage, UserTurn, UserTurnStatus,
};
use crate::auth::CredentialStatus;
use crate::ui::realm::components::Composer;
use crate::ui::realm::components::activity::ActivityRow;
use crate::ui::realm::components::agent_blocks::AgentBlocks;
use crate::ui::realm::components::mode_line::ModeLine;
use crate::ui::realm::components::prompt::system_clock;
use crate::ui::realm::components::status_bar::StatusBar;
use crate::ui::realm::components::stream_section::Stream;
use crate::ui::realm::file_reference::FileReference;
use crate::ui::realm::layout::Layout;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::slash::ModeCatalogEntry;
use crate::ui::realm::slash::PickerKind;
use crate::ui::realm::types::{Id, UiMsg};
use crate::ui::store::agent::AGENT_COMMAND_CHANNEL_CLOSED_ERROR;
use crate::ui::store::agent::SubmissionSource;
use crate::ui::store::agent::WaitingKind;
use crate::ui::store::ui::ActiveTheme;
use crate::ui::store::ui::modal_picker_open;
use crate::ui::store::ui::terminal_size;
use crate::ui::theme::UiTheme;
use crate::ui::views::projection::render_session_lines_with_style;
use chrono::{DateTime, Utc};
use ratatui::Frame;
use ratatui::text::Line;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tempfile::TempDir;
use tuirealm::application::ApplicationResult;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::Attribute;

mod agent_blocks;
mod agent_events;
mod agent_viewport;
mod approval_queue;
mod builtin_commands;
mod child_inspector;
mod command_picker;
mod composer_history;
mod file_picker;
mod file_reference;
mod footer_rows;
mod frame_tick;
mod input_edge_cases;
mod interrupt_hold;
mod layout;
mod live_tool_progress;
mod mode_line;
mod mode_picker;
mod model_theme_picker;
mod permissions_panel;
mod picker_state;
mod prompt_panel;
mod prompt_rejection;
mod provider_picker;
mod publish_sync;
mod published_state;
mod question_panel;
mod runtime_lifecycle;
mod scrollback;
mod shell_approval;
mod short_terminal;
mod skill_commands;
mod status_bar;
mod stream_projection;
mod stream_replanning;
mod submission;
mod todo_checklist;
mod view_render;

// Shared test helpers
mod fixtures;
mod harness;
mod rendering;
mod terminals;
use fixtures::*;
use harness::*;
use rendering::*;
use terminals::*;

/// A Session with one tool of `name` in a Streaming turn (Running) or a Finalized one (Completed).
fn session_with_tool(base: &Session, name: &str, tool_id: uuid::Uuid, running: bool) -> Session {
    let mut session = base.clone();
    let item = if running {
        ToolItem::fixture(
            name,
            r#"{"command":"printf hello","timeout_ms":50}"#,
            ToolItemStatus::Running,
            None,
        )
    } else {
        ToolItem::fixture(
            name,
            r#"{"command":"printf hello","timeout_ms":50}"#,
            ToolItemStatus::Completed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "final".to_string(),
            )),
        )
    };
    let status = if running {
        TurnStatus::Streaming
    } else {
        TurnStatus::Finalized
    };
    session.turns_mut_for_test().clear();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        status,
        vec![Item::Tool(item.with_id(tool_id))],
    ));
    session
}

/// Shows a question the way the agent does: a root snapshot whose completed response holds a
/// `question` call waiting for the user.
fn present_question<T: MisoTerminal>(model: &mut Runtime<T>) -> crate::agent::protocol::QuestionId {
    let base = model
        .agent
        .borrow()
        .select(Session::clone)
        .unwrap_or_default();
    let tool_item_id = uuid::Uuid::new_v4();
    let session = session_awaiting(base, vec![asked_item(tool_item_id)]);
    let id = crate::agent::protocol::QuestionId {
        session_id: session.id(),
        tool_item_id,
    };
    model.publish(session);
    id
}
