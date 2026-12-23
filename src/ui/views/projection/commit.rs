use super::block::{
    AssistantBlockStreaming, CommitBoundary, LineCommitPlan, LiveOutput, ProjectedAssistantBlock,
    RenderBlock, RenderedBlocks, RenderedLine, RenderedSession, Repeat, UserBlock, Verbosity,
};
use super::item::{
    project_assistant_blocks_with_live_shell_output, project_delegated_message_blocks,
    project_user_blocks,
};
use super::render::{
    ANSWER_GUTTER, content_width, display_width, prepend_blank_lines, render_blocks_to_lines,
};
use crate::agent::types::{Item, ReasoningItemStatus, Session, Turn, TurnStatus};
use crate::ui::theme::UiTheme;
use crate::ui::views::text::sanitize_terminal_text;
use ratatui::style::Style;
use std::collections::HashMap;
use std::sync::Arc;

/// What a render of the session depends on besides the session itself.
#[derive(Clone, Copy)]
pub(crate) struct RenderContext<'a> {
    pub(crate) theme: &'a UiTheme,
    pub(crate) width: u16,
    pub(crate) thinking_tick: usize,
    pub(crate) verbosity: Verbosity,
}

/// Renders in Verbose Mode, so the tests that read card bodies see them.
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
    render_session_lines_with_style_and_tick(session, theme, width, 0, Verbosity::Verbose)
}

#[cfg(test)]
pub(crate) fn render_session_lines_with_verbosity(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> RenderedSession {
    render_session_lines_with_style_and_tick(session, theme, width, 0, verbosity)
}

pub(crate) fn render_session_lines_with_style_and_tick(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    verbosity: Verbosity,
) -> RenderedSession {
    render_session_lines_with_live_shell_output(
        session,
        RenderContext {
            theme,
            width,
            thinking_tick,
            verbosity,
        },
        &HashMap::new(),
    )
}

pub(crate) fn render_session_lines_with_live_shell_output(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> RenderedSession {
    render_session_content(session, ctx, live_shell_output, true)
}

pub(crate) fn render_session_content(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
    assignment_banner: bool,
) -> RenderedSession {
    render_session_until(
        session,
        ctx,
        live_shell_output,
        assignment_banner,
        None,
        None,
    )
}

/// Renders the session like [`render_session_content`], replaying each turn whose `Arc` is
/// unchanged since the last render of `cache`.
pub(crate) fn render_session_cached(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
    assignment_banner: bool,
    cache: &mut TurnRenderCache,
) -> RenderedSession {
    render_session_until(
        session,
        ctx,
        live_shell_output,
        assignment_banner,
        None,
        Some(cache),
    )
}

/// Number of lines the stable prefix ending at `boundary` occupies when the
/// live `session` is rendered at `width`, or `None` when the boundary cannot be
/// located (which the commit invariants make unreachable).
///
/// Everything before a boundary is immutable, so this equals the
/// `stable_line_count` a copy of the session taken when the boundary was
/// recorded would have at `width`, without keeping that copy.
pub(crate) fn committed_prefix_line_count(
    session: &Session,
    boundary: Option<&CommitBoundary>,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    verbosity: Verbosity,
) -> Option<usize> {
    let Some(boundary) = boundary else {
        return Some(0);
    };
    let rendered = render_session_until(
        session,
        RenderContext {
            theme,
            width,
            thinking_tick,
            verbosity,
        },
        &HashMap::new(),
        true,
        Some(boundary),
        None,
    );
    (rendered.boundary.as_ref() == Some(boundary)).then_some(rendered.stable_line_count)
}

/// What one turn contributes to a rendered session. Line offsets are relative to the
/// turn's first line, so the same value can be replayed at any position.
#[derive(Clone)]
struct TurnRender {
    lines: Arc<[RenderedLine]>,
    /// The last stable prefix end inside the turn, and the boundary that names it.
    stable: Option<(usize, CommitBoundary)>,
    /// Whether the session's stable prefix is still open after this turn.
    stable_open_out: bool,
    /// The requested `stop` boundary was reached inside this turn.
    stopped: bool,
}

/// A turn's render while it is being built; `render_turn` freezes it into a `TurnRender`.
struct TurnDraft {
    lines: Vec<RenderedLine>,
    stable: Option<(usize, CommitBoundary)>,
    stable_open_out: bool,
    stopped: bool,
}

impl TurnDraft {
    fn push(
        &mut self,
        lines: Vec<RenderedLine>,
        stable_until: Option<usize>,
        boundary: CommitBoundary,
    ) {
        self.lines.extend(lines);
        if let Some(stable_until) = stable_until {
            self.stable = Some((stable_until, boundary));
        }
    }

    fn freeze(self) -> TurnRender {
        TurnRender {
            lines: self.lines.into(),
            stable: self.stable,
            stable_open_out: self.stable_open_out,
            stopped: self.stopped,
        }
    }
}

/// The turns of earlier renders, so a turn whose `Arc` is unchanged is not projected again.
///
/// A turn's lines depend only on the turn itself, its index, whether lines precede it, whether
/// the stable prefix is still open, the width, the theme, the verbosity, and (for a Running
/// reasoning item) the thinking tick. All of those are part of the key.
#[derive(Default)]
pub(crate) struct TurnRenderCache {
    width: u16,
    theme: Option<UiTheme>,
    verbosity: Verbosity,
    entries: Vec<TurnCacheEntry>,
    /// Turns projected (not replayed) so far.
    #[cfg(test)]
    pub(crate) projected: usize,
}

struct TurnCacheEntry {
    /// Held so the pointer stays unique to this turn while the entry lives.
    turn: Arc<Turn>,
    prior_empty: bool,
    stable_open_in: bool,
    tick: usize,
    render: TurnRender,
}

impl std::fmt::Debug for TurnRenderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnRenderCache")
            .field("turns", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl TurnRenderCache {
    fn reset_for(&mut self, ctx: &RenderContext<'_>) {
        if self.width != ctx.width
            || self.theme.as_ref() != Some(ctx.theme)
            || self.verbosity != ctx.verbosity
        {
            self.entries.clear();
            self.width = ctx.width;
            self.theme = Some(ctx.theme.clone());
            self.verbosity = ctx.verbosity;
        }
    }
}

/// The thinking tick that can change this turn's lines: only a Running reasoning item reads it.
fn turn_tick(turn: &Turn, thinking_tick: usize) -> usize {
    match turn {
        Turn::Assistant(assistant)
            if assistant.items().iter().any(|item| {
                matches!(&**item, Item::Reasoning(r) if r.status() == ReasoningItemStatus::Running)
            }) =>
        {
            thinking_tick
        }
        _ => 0,
    }
}

/// Whether live shell output feeds this turn, which makes its lines depend on more than the turn.
fn turn_reads_shell_output(
    turn: &Turn,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> bool {
    !live_shell_output.is_empty()
        && match turn {
            Turn::Assistant(assistant) => assistant.items().iter().any(
                |item| matches!(&**item, Item::Tool(tool) if live_shell_output.contains_key(&tool.id())),
            ),
            Turn::User(user) => user
                .tool_items()
                .iter()
                .any(|tool| live_shell_output.contains_key(&tool.id())),
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
        }
}

/// Renders the session, stopping as soon as the stable prefix reaches `stop`.
fn render_session_until(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
    assignment_banner: bool,
    stop: Option<&CommitBoundary>,
    mut cache: Option<&mut TurnRenderCache>,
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
                blocks: vec![RenderBlock::UserBlock(UserBlock {
                    text,
                    queued: false,
                })],
            },
            ctx.theme,
            ctx.width,
            ctx.verbosity,
        );
        let stable_until = Some(lines.len());
        push_rendered_lines(&mut rendered, lines, stable_until, CommitBoundary::Banner);
        if stop == Some(&CommitBoundary::Banner) {
            return rendered;
        }
    }

    if let Some(cache) = cache.as_deref_mut() {
        cache.reset_for(&ctx);
        cache.entries.truncate(session.turns().len());
    }

    for (turn_index, turn) in session.turns().iter().enumerate() {
        let prior_empty = rendered.len() == 0;
        let tick = turn_tick(turn, ctx.thinking_tick);
        let cacheable = stop.is_none() && !turn_reads_shell_output(turn, live_shell_output);
        let replay = cache
            .as_deref()
            .filter(|_| cacheable)
            .and_then(|cache| cache.entries.get(turn_index))
            .filter(|entry| {
                Arc::ptr_eq(&entry.turn, turn)
                    && entry.prior_empty == prior_empty
                    && entry.stable_open_in == stable_prefix_open
                    && entry.tick == tick
            })
            .map(|entry| entry.render.clone());
        let turn_render = match replay {
            Some(render) => render,
            None => {
                let render = render_turn(
                    turn,
                    turn_index,
                    prior_empty,
                    stable_prefix_open,
                    RenderContext {
                        thinking_tick: tick,
                        ..ctx
                    },
                    live_shell_output,
                    stop,
                );
                #[cfg(test)]
                if let Some(cache) = cache.as_deref_mut() {
                    cache.projected += 1;
                }
                if let Some(cache) = cache.as_deref_mut().filter(|_| cacheable) {
                    let entry = TurnCacheEntry {
                        turn: Arc::clone(turn),
                        prior_empty,
                        stable_open_in: stable_prefix_open,
                        tick,
                        render: render.clone(),
                    };
                    if turn_index < cache.entries.len() {
                        cache.entries[turn_index] = entry;
                    } else {
                        cache.entries.push(entry);
                    }
                }
                render
            }
        };
        let base = rendered.len();
        rendered.push_segment(turn_render.lines);
        if let Some((stable_until, boundary)) = turn_render.stable {
            rendered.stable_line_count = base + stable_until;
            rendered.boundary = Some(boundary);
        }
        stable_prefix_open = turn_render.stable_open_out;
        if turn_render.stopped {
            return rendered;
        }
    }

    rendered
}

/// Projects and wraps one turn. `prior_empty` and `stable_open` are the state the preceding
/// turns left behind.
fn render_turn(
    turn: &Turn,
    turn_index: usize,
    prior_empty: bool,
    stable_prefix_open: bool,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
    stop: Option<&CommitBoundary>,
) -> TurnRender {
    draft_turn(
        turn,
        turn_index,
        prior_empty,
        stable_prefix_open,
        ctx,
        live_shell_output,
        stop,
    )
    .freeze()
}

fn draft_turn(
    turn: &Turn,
    turn_index: usize,
    prior_empty: bool,
    mut stable_prefix_open: bool,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
    stop: Option<&CommitBoundary>,
) -> TurnDraft {
    let RenderContext {
        theme,
        width,
        thinking_tick,
        verbosity,
    } = ctx;
    let mut out = TurnDraft {
        lines: Vec::new(),
        stable: None,
        stable_open_out: stable_prefix_open,
        stopped: false,
    };
    let whole_turn = CommitBoundary::Block {
        turn: turn_index,
        block: 0,
        answer_lines: None,
    };
    match turn {
        Turn::User(user) => {
            // A Done turn, or one holding a settled User Shell Call, is settled: its lines never
            // change and it is not restored.
            if user.status() != crate::agent::types::UserTurnStatus::Done
                && !user.holds_settled_user_shell_call()
            {
                stable_prefix_open = false;
            }
            let blocks = project_user_blocks(user, live_shell_output);
            if !blocks.is_empty() {
                let lines =
                    render_blocks_to_lines(&RenderedBlocks { blocks }, theme, width, verbosity);
                let separator_count = usize::from(!prior_empty);
                let lines = prepend_blank_lines(lines, separator_count, Style::default(), width);
                let stable_until = stable_prefix_open.then_some(lines.len());
                out.push(lines, stable_until, whole_turn.clone());
                out.stopped = stop == Some(&whole_turn) && stable_until.is_some();
            }
        }
        Turn::DelegatedResult(result) => {
            let lines =
                crate::ui::views::agent_header::final_lines(result.attribution(), theme, width);
            let lines =
                prepend_blank_lines(lines, usize::from(!prior_empty), Style::default(), width);
            // Only an Accepted result is committed. Pending results are
            // moved behind every later turn on delivery
            // (`Session::select_child_results`) and Submitting ones can
            // revert to Pending, so committing either would duplicate or
            // drop scrollback. They render live and close the stable
            // prefix, as unaccepted user turns do.
            if result.attribution().delivery != crate::agent::types::ResultDeliveryState::Accepted {
                stable_prefix_open = false;
            }
            let stable_until = stable_prefix_open.then_some(lines.len());
            out.push(lines, stable_until, whole_turn.clone());
            out.stopped = stop == Some(&whole_turn) && stable_until.is_some();
        }
        Turn::DelegatedMessage(message) => {
            // Only a settled message is committed: its lines change when it settles, so a
            // sending one renders live and closes the stable prefix, as an unaccepted user turn
            // does. What follows waits for it and is committed after it, in order.
            if !message.is_settled() {
                stable_prefix_open = false;
            }
            let lines = render_blocks_to_lines(
                &RenderedBlocks {
                    blocks: project_delegated_message_blocks(message),
                },
                theme,
                width,
                verbosity,
            );
            let lines =
                prepend_blank_lines(lines, usize::from(!prior_empty), Style::default(), width);
            let stable_until = stable_prefix_open.then_some(lines.len());
            out.push(lines, stable_until, whole_turn.clone());
            out.stopped = stop == Some(&whole_turn) && stable_until.is_some();
        }
        Turn::Assistant(assistant) => {
            let mut turn_started = false;
            for (block_index, projected) in project_assistant_blocks_with_live_shell_output(
                assistant.items(),
                thinking_tick,
                live_shell_output,
            )
            .into_iter()
            .enumerate()
            {
                let ProjectedAssistantBlock { block, streaming } = projected;
                let folded =
                    matches!(&block, RenderBlock::ItemCard(card) if card.repeat == Repeat::Folded);
                let block_end = CommitBoundary::Block {
                    turn: turn_index,
                    block: block_index,
                    answer_lines: None,
                };

                let lines = render_blocks_to_lines(
                    &RenderedBlocks {
                        blocks: vec![block],
                    },
                    theme,
                    width,
                    verbosity,
                );
                // A Quiet Folded card draws nothing but keeps its boundary, so both modes
                // name the same blocks.
                if lines.is_empty() && !folded {
                    continue;
                }

                let block_separator_count = usize::from(
                    !lines.is_empty() && (turn_started || !prior_empty || !out.lines.is_empty()),
                );
                let lines =
                    prepend_blank_lines(lines, block_separator_count, Style::default(), width);

                // The recorded boundary sits inside this Answer block, at the
                // stable logical lines the streaming projection had then.
                // The block may have grown or finalized since; its stable
                // prefix is measured from the same leading text.
                if let Some(CommitBoundary::Block {
                    turn,
                    block,
                    answer_lines: Some(answer_lines),
                }) = stop
                    && (*turn, *block) == (turn_index, block_index)
                {
                    if let AssistantBlockStreaming::Answer { response_text } = &streaming {
                        let count =
                            wrapped_answer_prefix_line_count(response_text, *answer_lines, width);
                        let stable_until = out.lines.len()
                            + if count == 0 {
                                0
                            } else {
                                block_separator_count + count
                            };
                        out.stable = stop.cloned().map(|boundary| (stable_until, boundary));
                    }
                    out.stopped = true;
                    return out;
                }

                match assistant.status() {
                    TurnStatus::Finalized | TurnStatus::Interrupted => {
                        let stable_until =
                            stable_prefix_open.then_some(out.lines.len() + lines.len());
                        out.push(lines, stable_until, block_end.clone());
                        if stop == Some(&block_end) && stable_until.is_some() {
                            out.stopped = true;
                            return out;
                        }
                    }
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => match streaming {
                        AssistantBlockStreaming::Answer { response_text } => {
                            if response_text.is_empty() {
                                stable_prefix_open = false;
                                continue;
                            }

                            let answer_lines = stable_answer_logical_lines(&response_text);
                            let stable_response_line_count = wrapped_answer_prefix_line_count(
                                &response_text,
                                answer_lines,
                                width,
                            );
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
                            let stable_until =
                                stable_prefix_open.then_some(out.lines.len() + stable_line_count);
                            out.push(
                                lines,
                                stable_until,
                                CommitBoundary::Block {
                                    turn: turn_index,
                                    block: block_index,
                                    answer_lines: Some(answer_lines),
                                },
                            );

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
                                out.push(lines, None, block_end.clone());
                            } else {
                                let stable_until =
                                    stable_prefix_open.then_some(out.lines.len() + lines.len());
                                out.push(lines, stable_until, block_end.clone());
                                if stop == Some(&block_end) && stable_until.is_some() {
                                    out.stopped = true;
                                    return out;
                                }
                            }
                        }
                    },
                }

                turn_started |= !out.lines.is_empty();
            }

            // An open turn can still grow above anything after it, so nothing after it is stable.
            if matches!(
                assistant.status(),
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
            ) {
                stable_prefix_open = false;
            }
        }
        Turn::Summary(_) => {}
    }
    out.stable_open_out = stable_prefix_open;
    out
}

/// Complete logical lines of a streaming answer: those already ended by `\n`.
fn stable_answer_logical_lines(text: &str) -> usize {
    sanitize_terminal_text(text).matches('\n').count()
}

/// Wrapped height of the first `logical_lines` logical lines of `text`.
fn wrapped_answer_prefix_line_count(text: &str, logical_lines: usize, width: u16) -> usize {
    if logical_lines == 0 {
        return 0;
    }

    // Answers are paragraphs, so count rows with the same word wrap the renderer uses.
    let width = content_width(usize::from(width), display_width(ANSWER_GUTTER));
    sanitize_terminal_text(text)
        .split('\n')
        .take(logical_lines)
        .map(|line| crate::ui::views::text::wrap_words(line, width).len())
        .sum()
}

/// Appends `lines`; when they are stable, the stable prefix now ends at
/// `stable_until`, which `boundary` names independently of width.
fn push_rendered_lines(
    rendered: &mut RenderedSession,
    lines: Vec<RenderedLine>,
    stable_until: Option<usize>,
    boundary: CommitBoundary,
) {
    rendered.push_segment(lines.into());
    if let Some(stable_until) = stable_until {
        rendered.stable_line_count = stable_until;
        rendered.boundary = Some(boundary);
    }
}

/// What to insert into scrollback now, and how many lines are committed afterwards. Depends on
/// `stable_line_count` only, never on the viewport.
pub(crate) fn plan_line_commit(
    rendered: &RenderedSession,
    committed_line_count: usize,
) -> LineCommitPlan {
    let next_committed_line_count = committed_line_count.max(rendered.stable_line_count);
    LineCommitPlan {
        newly_committed: rendered.range(committed_line_count..next_committed_line_count),
        next_committed_line_count,
    }
}

/// The live lines that fit in `stream_height`. Viewport clipping does not commit or discard the
/// hidden unstable lines.
pub(crate) fn visible_tail(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> Vec<RenderedLine> {
    let height = usize::from(stream_height);
    let start = committed_line_count.max(rendered.len().saturating_sub(height));
    rendered.range(start..rendered.len())
}
