mod block;
mod commit;
mod item;
mod logical;
mod render;
mod runs;
mod tool_input;

pub(crate) use block::{CommitBoundary, LiveOutput, RenderedSession, Verbosity};
pub(crate) use commit::{
    RenderContext, TurnBlock, TurnRenderCache, assignment_block, committed_prefix_line_count,
    plan_line_commit, render_session_cached, render_session_lines_with_style_and_tick,
    separator_rows, turn_blocks, turn_reads_shell_output, turn_tick, visible_tail,
};
#[cfg(test)]
pub(crate) use logical::Wrap;
pub(crate) use logical::{Content, Fill, LogicalLine};
pub(crate) use render::{split_and_wrap_lines, truncate_to_display_width};

#[cfg(test)]
pub(crate) use commit::render_session_lines_with_verbosity;

#[cfg(test)]
mod tests;
