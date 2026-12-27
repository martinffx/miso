use super::build::{RuntimeOpts, RuntimeParts};
use super::*;
use crate::agent::protocol::{Action, Decision};
use crate::agent::types::{
    AssistantTurn, AssistantTurnStatus, Item, ReasoningItem, ReasoningItemStatus, ResponseItem,
    Session, ToolItem, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurn, UserTurnStatus,
};
use crate::auth::CredentialStatus;
use crate::ui::components::projection::{Verbosity, render_session_lines_with_verbosity};
use crate::ui::components::theme::UiTheme;
use crate::ui::realm::layout::Layout;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::layout::{MIN_COMPOSER_HEIGHT, MIN_STREAM_HEIGHT, STATUS_HEIGHT};
use crate::ui::realm::types::{Id, UiMsg};
use crate::ui::store::agent::SubmissionSource;
use crate::ui::store::agent::WaitingKind;
use crate::ui::store::ui::PickerKind;
use crate::ui::store::ui::modal_picker_open;
use crate::ui::store::ui::terminal_size;
use crate::ui::views::Composer;
use crate::ui::views::activity::ActivityRow;
use crate::ui::views::agent_rows::AgentRows;
use crate::ui::views::mode_line::ModeLine;
use crate::ui::views::prompt::{WallClock, system_clock};
use crate::ui::views::status_bar::StatusBar;
use crate::ui::views::stream_section::Stream;
use chrono::{DateTime, Utc};
use miso_core::config::ThemeName;
use ratatui::Frame;
use ratatui::text::Line;
use std::path::PathBuf;
use std::sync::Mutex;
use tuirealm::application::ApplicationResult;
use tuirealm::listener::EventListenerCfg;
use tuirealm::props::Attribute;

mod agent_events;
mod agent_list_focus;
mod agent_rows;
mod approval_queue;
mod builtin_commands;
mod child_composer;
mod child_inspector;
mod clipboard;
mod command_picker;
mod composer_history;
mod file_reference;
mod footer_rows;
mod frame_tick;
mod fullscreen;
mod interrupt_hold;
mod live_tool_progress;
mod mcp_status;
mod mode_line;
mod model_theme_picker;
mod permissions_panel;
mod program_status;
mod project_servers_prompt;
mod prompt_panel;
mod prompt_rejection;
mod publish_sync;
mod published_state;
mod question_panel;
mod reload;
mod remote_transport;
mod runtime_lifecycle;
mod scrollback;
mod scrollback_resize;
mod shell_approval;
mod shell_draft;
mod status_bar;
mod stream_projection;
mod stream_replanning;
mod todo_checklist;
mod trust_prompt;
mod turn_progress;
mod verbose_mode;
mod view_render;
mod which_key;

// Shared test helpers
mod fixtures;
mod harness;
mod rendering;
mod runtime_ext;
mod session_fixtures;
mod terminals;
use fixtures::*;
use harness::*;
use rendering::*;
use session_fixtures::*;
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

#[test]
fn the_banner_names_the_sandbox_state_the_daemon_reported() {
    use crate::protocol::{SandboxBackend, SandboxStatus};
    use crate::ui::components::banner::SandboxNotice;

    for (status, backend) in [
        (SandboxBackend::Seatbelt, "seatbelt"),
        (SandboxBackend::Bubblewrap, "bubblewrap"),
    ] {
        assert!(matches!(
            super::sandbox_notice(&SandboxStatus::On(status)),
            SandboxNotice::On(name) if name == backend
        ));
    }
    let unavailable = SandboxStatus::Unavailable("no bwrap".into());
    assert!(matches!(
        super::sandbox_notice(&unavailable),
        SandboxNotice::Unavailable("no bwrap")
    ));
    assert!(matches!(
        super::sandbox_notice(&SandboxStatus::Off),
        SandboxNotice::Off
    ));
}
