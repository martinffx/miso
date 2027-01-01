//! Views: each owns its local state, selects what it shows from the Stores, handles keys and
//! draws with Components. None imports the Runtime.

mod activity;
mod agent_rows;
mod agents;
mod clipboard;
mod composer;
mod config_prompt;
mod file_reference;
mod footer_selection;
mod global_events;
mod interrupt;
mod layout;
mod mcp_status;
mod mode_line;
mod permission_prompt;
mod permissions;
mod picker;
mod plan_review;
mod project_servers_prompt;
mod prompt;
mod question_prompt;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the Composer Pickers do not rank with it yet")
)]
mod ranking;
mod slash;
mod startup;
mod status_bar;
mod submit;
mod text_editor;
mod todos;
mod transcript;
mod trust_prompt;
mod types;
mod usage_context;
mod viewed_agent;
mod which_key;

pub use activity::{ActivityRow, activity_props};
pub use agent_rows::AgentRows;
pub use clipboard::{Clipboard, Delivery, SharedClipboard, TerminalCopy};
pub use composer::Composer;
pub use config_prompt::ConfigPrompt;
pub use footer_selection::FooterSelection;
pub use global_events::GlobalEvents;
pub use interrupt::{InterruptSource, Interrupter};
pub use layout::{ACTIVITY_HEIGHT, Measure};
pub use mcp_status::McpStatusRows;
pub use mode_line::ModeLine;
pub use permission_prompt::PermissionPrompt;
pub use permissions::PermissionsPanel;
pub use picker::Picker;
pub use plan_review::PlanReviewView;
pub use project_servers_prompt::ProjectServersPrompt;
pub use prompt::HELD_KEY_DWELL;
pub use prompt::{Clock, WallClock, system_clock, system_wall_clock};
pub use question_prompt::QuestionPrompt;
pub use slash::catalog::picker_model_name;
pub use startup::{LoadWarning, PermissionsOverview, StartupSelectionMetadata};
pub use status_bar::StatusBar;
pub use submit::send_submission;
pub use todos::Checklist;
pub use transcript::Transcript;
pub use trust_prompt::{TrustPrompt, asks_at_startup, sandbox_active, standing as trust_standing};
pub use types::{Id, RealmApp, UiMsg};
pub use usage_context::UsageContext;
pub use which_key::WhichKey;

/// Selector: the colours of the UI Store's active theme.
pub fn theme(state: &miso_ui_store::ui::UiState) -> miso_ui_components::theme::UiTheme {
    miso_ui_components::theme::colors(state.theme).clone()
}
