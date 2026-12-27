pub mod activity;
pub mod agent_rows;
pub mod composer;
pub mod config_prompt;
pub mod global_events;
pub mod mcp_status;
pub mod mode_line;
pub mod project_servers_prompt;
pub mod status_bar;
pub mod stream_section;
pub(crate) mod text_editor;
pub mod todos;
pub mod transcript;
pub mod trust_prompt;
pub mod viewed_agent;
pub mod which_key;

pub use composer::Composer;
pub use global_events::GlobalEvents;

pub mod permission_prompt;
pub mod permissions;
pub mod picker;
pub mod prompt;
pub mod question_prompt;

/// Selector: the colours of the UI Store's active theme.
pub(crate) fn theme(
    state: &crate::ui::store::ui::UiState,
) -> crate::ui::components::theme::UiTheme {
    crate::ui::components::theme::colors(state.theme).clone()
}
