use super::block::{
    AssistantBlockStreaming, LineCommitPlan, ProjectedAssistantBlock, RenderBlock, RenderedBlocks,
    RenderedLine, RenderedSession, UserBlock,
};
use super::item::{project_assistant_blocks_with_live_shell_output, project_user_blocks};
use super::render::{
    content_width, display_width, prepend_blank_lines, render_blocks_to_lines, split_and_wrap_lines,
};
use crate::agent::shell::ShellOutputChunk;
use crate::agent::types::{Item, Session, Turn, TurnStatus};
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::theme::UiTheme;
use ratatui::style::Style;
use std::collections::HashMap;

#[cfg(test)]
pub(crate) fn render_session_lines(session: &Session) -> RenderedSession {
    render_session_lines_with_style(session, &crate::ui::theme::default_theme(), 0)
}

#[cfg(test)]
pub(crate) fn render_session_lines_with_style(
    session: &Session,
    theme: &UiTheme,
    width: u16,
) -> RenderedSession {
    render_session_lines_with_style_and_tick(session, theme, width, 0)
}

pub(crate) fn render_session_lines_with_style_and_tick(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
) -> RenderedSession {
    render_session_lines_with_live_shell_output(
        session,
        theme,
        width,
        thinking_tick,
        &HashMap::new(),
    )
}

pub(crate) fn render_session_lines_with_live_shell_output(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
) -> RenderedSession {
    render_session_content(
        session,
        theme,
        width,
        thinking_tick,
        live_shell_output,
        true,
    )
}

pub(crate) fn render_session_content(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
    assignment_banner: bool,
) -> RenderedSession {
    let mut rendered = RenderedSession::default();
    let mut stable_prefix_open = true;
    if let Some(delegation) = session.delegation().filter(|_| assignment_banner) {
        let mut text = format!(
            "Assignment from agent {} ({})\n{}",
            delegation.delegating_session_id, delegation.label, delegation.assignment.text
        );
        if let Some(crate::agent::types::RunOutcome::Failed { error, .. }) = delegation.outcome() {
            text.push_str(&format!("\nRun failed: {error}"));
        }
        let lines = render_blocks_to_lines(
            &RenderedBlocks {
                blocks: vec![RenderBlock::UserBlock(UserBlock { text })],
            },
            theme,
            width,
        );
        let stable_until = Some(lines.len());
        push_rendered_lines(&mut rendered, lines, stable_until);
    }

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if user.status != crate::agent::types::UserTurnStatus::Done {
                    stable_prefix_open = false;
                }
                let blocks = project_user_blocks(user);
                if blocks.is_empty() {
                    continue;
                }
                let lines = render_blocks_to_lines(&RenderedBlocks { blocks }, theme, width);
                let separator_count = if rendered.lines.is_empty() { 0 } else { 1 };
                let lines = prepend_blank_lines(lines, separator_count, Style::default(), width);
                let stable_until = if stable_prefix_open {
                    Some(rendered.lines.len() + lines.len())
                } else {
                    None
                };
                push_rendered_lines(&mut rendered, lines, stable_until);
            }
            Turn::DelegatedResult(result) => {
                let lines =
                    crate::ui::realm::agents::final_lines(result.attribution(), theme, width);
                let lines = prepend_blank_lines(
                    lines,
                    usize::from(!rendered.lines.is_empty()),
                    Style::default(),
                    width,
                );
                // Only an Accepted result is committed. Pending results are
                // moved behind every later turn on delivery
                // (`Session::select_child_results`) and Submitting ones can
                // revert to Pending, so committing either would duplicate or
                // drop scrollback. They render live and close the stable
                // prefix, as unaccepted user turns do.
                if result.attribution().delivery
                    != crate::agent::types::ResultDeliveryState::Accepted
                {
                    stable_prefix_open = false;
                }
                let stable_until = stable_prefix_open.then_some(rendered.lines.len() + lines.len());
                push_rendered_lines(&mut rendered, lines, stable_until);
            }
            Turn::Assistant(assistant) => {
                let mut turn_started = false;
                for projected in project_assistant_blocks_with_live_shell_output(
                    &assistant.items,
                    thinking_tick,
                    live_shell_output,
                ) {
                    let ProjectedAssistantBlock { block, streaming } = projected;

                    let lines = render_blocks_to_lines(
                        &RenderedBlocks {
                            blocks: vec![block],
                        },
                        theme,
                        width,
                    );
                    if lines.is_empty() {
                        continue;
                    }

                    let block_separator_count = if turn_started || !rendered.lines.is_empty() {
                        1
                    } else {
                        0
                    };
                    let lines =
                        prepend_blank_lines(lines, block_separator_count, Style::default(), width);

                    match assistant.status() {
                        TurnStatus::Finalized | TurnStatus::Interrupted => {
                            let stable_until = if stable_prefix_open {
                                Some(rendered.lines.len() + lines.len())
                            } else {
                                None
                            };
                            push_rendered_lines(&mut rendered, lines, stable_until);
                        }
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => match streaming
                        {
                            AssistantBlockStreaming::Answer { response_text } => {
                                if response_text.is_empty() {
                                    stable_prefix_open = false;
                                    continue;
                                }

                                let stable_response_line_count =
                                    streaming_stable_response_line_count(&response_text, width);
                                let stable_line_count = if stable_prefix_open {
                                    if stable_response_line_count == 0 {
                                        0
                                    } else {
                                        block_separator_count + stable_response_line_count
                                    }
                                } else {
                                    0
                                };
                                let line_count = lines.len();
                                let stable_until = if stable_prefix_open {
                                    Some(rendered.lines.len() + stable_line_count)
                                } else {
                                    None
                                };
                                push_rendered_lines(&mut rendered, lines, stable_until);

                                if stable_line_count < line_count {
                                    stable_prefix_open = false;
                                }
                                turn_started = true;
                                continue;
                            }
                            AssistantBlockStreaming::ItemCard {
                                stable_while_streaming,
                            } => {
                                if !stable_while_streaming {
                                    stable_prefix_open = false;
                                    push_rendered_lines(&mut rendered, lines, None);
                                } else {
                                    let stable_until = if stable_prefix_open {
                                        Some(rendered.lines.len() + lines.len())
                                    } else {
                                        None
                                    };
                                    push_rendered_lines(&mut rendered, lines, stable_until);
                                }
                            }
                        },
                    }

                    turn_started = true;
                }

                if matches!(
                    assistant.status(),
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                ) && assistant.items.iter().any(
                    |item| matches!(item, Item::Response(response) if response.text.is_empty()),
                ) {
                    stable_prefix_open = false;
                }
            }
            Turn::Summary(_) => {}
        }
    }

    rendered
}

fn streaming_stable_response_line_count(text: &str, width: u16) -> usize {
    let sanitized = sanitize_terminal_text(text);
    let stable_logical_line_count = sanitized.matches('\n').count();
    if stable_logical_line_count == 0 {
        return 0;
    }

    let stable_prefix = sanitized
        .split('\n')
        .take(stable_logical_line_count)
        .collect::<Vec<_>>()
        .join("\n");
    split_and_wrap_lines(
        &stable_prefix,
        content_width(usize::from(width), display_width(" ")),
    )
    .len()
}

fn push_rendered_lines(
    rendered: &mut RenderedSession,
    lines: Vec<RenderedLine>,
    stable_until: Option<usize>,
) {
    rendered.lines.extend(lines);
    if let Some(stable_until) = stable_until {
        rendered.stable_line_count = stable_until;
    }
}

pub(crate) fn plan_line_commit(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> LineCommitPlan {
    let stream_height = usize::from(stream_height);
    let commit_until = rendered.stable_line_count;
    let next_committed_line_count = committed_line_count.max(commit_until);

    let newly_committed_start = committed_line_count.min(rendered.lines.len());
    let newly_committed_end = next_committed_line_count.min(rendered.lines.len());
    let newly_committed = if newly_committed_start < newly_committed_end {
        rendered.lines[newly_committed_start..newly_committed_end].to_vec()
    } else {
        Vec::new()
    };

    // Viewport clipping does not commit or discard the hidden unstable lines.
    let visible_start = next_committed_line_count
        .max(rendered.lines.len().saturating_sub(stream_height))
        .min(rendered.lines.len());
    let visible_tail = rendered.lines[visible_start..].to_vec();

    LineCommitPlan {
        newly_committed,
        next_committed_line_count,
        visible_tail,
    }
}
