mod block;
mod commit;
mod item;
mod logical;
mod render;
mod runs;
mod tool_input;
mod work_group;

pub use block::{LastQueued, LiveOutput, RenderedSession, Verbosity};
pub(crate) use commit::{BlockItems, TranscriptBlock, oversized_block, turn_blocks};
pub use commit::{
    Opened, RenderContext, TurnBlock, TurnRenderCache, assignment_block, render_session_cached,
    render_session_lines_with_style_and_tick, separator_rows, turn_reads_shell_output, turn_tick,
};
pub use logical::{Content, Fill, LogicalLine, Wrap};
pub(crate) use logical::{joined, push_merged};
pub(crate) use render::{ANSWER_GUTTER, plan_lines, text_lines};
pub use render::{split_and_wrap_lines, truncate_to_display_width};

#[cfg(any(test, feature = "test-support"))]
pub use commit::render_session_lines_with_verbosity;

#[cfg(test)]
mod tests;
