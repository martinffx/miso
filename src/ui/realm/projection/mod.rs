mod block;
mod commit;
mod item;
mod render;

pub(crate) use block::{CommitBoundary, RenderedSession};
pub(crate) use commit::{
    committed_prefix_line_count, plan_line_commit, render_session_content,
    render_session_lines_with_live_shell_output, render_session_lines_with_style_and_tick,
};
pub(in crate::ui::realm) use render::wrap_logical_line;
pub(crate) use render::{split_and_wrap_lines, truncate_to_display_width};

#[cfg(test)]
pub(crate) use commit::render_session_lines_with_style;

#[cfg(test)]
mod tests;
