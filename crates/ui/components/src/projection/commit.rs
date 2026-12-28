use super::block::{
    AssistantBlockStreaming, CommitBoundary, LineCommitPlan, LiveOutput, ProjectedAssistantBlock,
    RenderBlock, RenderedLine, RenderedSession, Repeat, UserBlock, Verbosity,
};
use super::item::{
    project_assistant_blocks, project_assistant_blocks_with_live_shell_output,
    project_delegated_message_blocks, project_user_blocks,
};
use super::logical::LogicalLine;
use super::render::{
    ANSWER_GUTTER, block_lines, content_width, display_width, prepend_blank_lines,
};
use crate::markdown::{self, HighlightCache};
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use miso_core::types::{
    AssistantTurn, Item, ItemId, ReasoningItemStatus, Session, Turn, TurnStatus,
};
use ratatui::style::Style;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What a render of the session depends on besides the session itself.
#[derive(Clone, Copy)]
pub struct RenderContext<'a> {
    pub theme: &'a UiTheme,
    pub width: u16,
    pub thinking_tick: usize,
    pub verbosity: Verbosity,
}

/// Renders in Verbose Mode, so the tests that read card bodies see them.
#[cfg(test)]
pub(crate) fn render_session_lines(session: &Session) -> RenderedSession {
    render_session_lines_with_style(session, &crate::theme::default_theme(), 0)
}

#[cfg(test)]
pub(crate) fn render_session_lines_with_style(
    session: &Session,
    theme: &UiTheme,
    width: u16,
) -> RenderedSession {
    render_session_lines_with_style_and_tick(session, theme, width, 0, Verbosity::Verbose)
}

#[cfg(any(test, feature = "test-support"))]
pub fn render_session_lines_with_verbosity(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> RenderedSession {
    render_session_lines_with_style_and_tick(session, theme, width, 0, verbosity)
}

pub fn render_session_lines_with_style_and_tick(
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
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
) -> RenderedSession {
    render_session_content(session, ctx, live_shell_output, true)
}

pub(crate) fn render_session_content(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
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
pub fn render_session_cached(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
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
pub fn committed_prefix_line_count(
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
pub struct TurnRenderCache {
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

/// Detail opened locally in one Transcript pane. The last call names a repeated run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Opened {
    Thoughts(ItemId),
    Tools(ItemId),
    Call(ItemId),
}

impl Opened {
    pub(crate) fn first(self) -> ItemId {
        match self {
            Self::Tools(id) | Self::Thoughts(id) | Self::Call(id) => id,
        }
    }
}

/// What a Transcript block stands for. A Work Group has its own identity even if its first
/// Item also has a card of its own.
#[derive(Clone)]
pub(crate) enum BlockItems {
    Turn,
    Item(ItemId),
    Call {
        item: ItemId,
        /// The header that would be drawn with this call closed.
        owner: ItemId,
    },
    /// The first expanded card carries the section switch in its gutter.
    Expanded {
        section: Opened,
        item: ItemId,
        clickable: bool,
    },
    WorkGroup {
        section: Opened,
        /// Members with a card in Normal or Verbose, including folded repeats.
        cards: Arc<[ItemId]>,
    },
}

impl BlockItems {
    pub(crate) fn target_at(&self, row: usize, column: u16) -> Option<Opened> {
        match self {
            Self::Expanded { section, .. } if row == 0 && column == 0 => Some(*section),
            Self::WorkGroup { .. } => self.target(),
            _ if row == 0 => self.target(),
            _ => None,
        }
    }

    /// Both switches on an expanded header affect whether this turn can be reused.
    pub(crate) fn targets(&self) -> impl Iterator<Item = Opened> {
        let section = match self {
            Self::Expanded { section, .. } => Some(*section),
            _ => None,
        };
        section.into_iter().chain(self.target())
    }

    pub(crate) fn target(&self) -> Option<Opened> {
        match self {
            Self::WorkGroup { section, cards } if !cards.is_empty() => Some(*section),
            Self::Expanded {
                item,
                clickable: true,
                ..
            } => Some(Opened::Call(*item)),
            Self::Call { owner, .. } => Some(Opened::Call(*owner)),
            _ => None,
        }
    }
}

/// One block of a turn before the wrap.
pub struct TurnBlock {
    pub(crate) items: BlockItems,
    pub(crate) lines: Vec<LogicalLine>,
    /// Drawn right under the block before it, with no blank row between.
    pub(crate) joined: bool,
}

/// The blank rows above a block that draws `rows` rows, `drawn_above` saying whether anything is
/// drawn above it.
pub fn separator_rows(joined: bool, drawn_above: bool, rows: usize) -> usize {
    usize::from(!joined && drawn_above && rows > 0)
}

/// The blocks of `turn` in drawn order, its code coloured through `code`.
pub(crate) fn turn_blocks(
    turn: &Turn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
    thinking_clock_secs: Option<i64>,
    code: &mut HighlightCache,
    opened: &HashSet<Opened>,
) -> Vec<TurnBlock> {
    match turn {
        Turn::Assistant(assistant) if ctx.verbosity != Verbosity::Verbose => {
            super::work_group::transcript_blocks(
                assistant,
                ctx,
                live_shell_output,
                thinking_clock_secs,
                opened,
                code,
            )
        }
        Turn::Assistant(assistant) => {
            let markup = Markup::Markdown(code);
            assistant_blocks(assistant, ctx, live_shell_output, markup)
                .map(|assistant| assistant.block)
                .collect()
        }
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            unstreamed_blocks(turn, ctx, live_shell_output)
        }
    }
}

/// The prompt row at the top of a Subagent's Session: its Assignment.
pub fn assignment_block(session: &Session, ctx: RenderContext<'_>) -> Option<TurnBlock> {
    let delegation = session.delegation()?;
    let mut text = format!(
        "Assignment from agent {} ({})\n{}",
        delegation.delegating_session_id, delegation.label, delegation.assignment.text
    );
    if let Some(miso_core::types::RunOutcome::Failed { error, .. }) = delegation.outcome() {
        text.push_str(&format!("\nRun failed: {error}"));
    }
    let block = RenderBlock::UserBlock(UserBlock {
        text,
        queued: false,
    });
    Some(turn_block(None, &block, ctx, false))
}

pub(super) fn turn_block(
    item: Option<ItemId>,
    block: &RenderBlock,
    ctx: RenderContext<'_>,
    joined: bool,
) -> TurnBlock {
    TurnBlock {
        items: item.map_or(BlockItems::Turn, BlockItems::Item),
        lines: block_lines(block, ctx.theme, ctx.width, ctx.verbosity),
        joined,
    }
}

/// The blocks of a turn that does not stream: all but an Assistant Turn's. A User Turn's cards sit
/// right under its text.
fn unstreamed_blocks(
    turn: &Turn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
) -> Vec<TurnBlock> {
    match turn {
        Turn::User(user) => project_user_blocks(user, live_shell_output)
            .iter()
            .enumerate()
            .map(|(index, (item, block))| turn_block(*item, block, ctx, index > 0))
            .collect(),
        Turn::DelegatedResult(result) => vec![TurnBlock {
            items: BlockItems::Turn,
            lines: vec![crate::agent_header::final_line(
                result.attribution(),
                ctx.theme,
                ctx.width,
            )],
            joined: false,
        }],
        Turn::DelegatedMessage(message) => project_delegated_message_blocks(message)
            .iter()
            .map(|block| turn_block(None, block, ctx, false))
            .collect(),
        Turn::Assistant(_) | Turn::Summary(_) => Vec::new(),
    }
}

/// An Assistant Turn's block, with what decides how much of it is stable.
struct AssistantBlock {
    block: TurnBlock,
    streaming: AssistantBlockStreaming,
    /// A Normal Mode card a later identical call draws for.
    folded: bool,
}

/// How an Assistant Turn's answers and Thoughts are drawn: as Markdown in the Transcript, as typed
/// in scrollback, which is frozen (ADR-0024).
enum Markup<'c> {
    Plain,
    Markdown(&'c mut HighlightCache),
}

fn assistant_blocks<'a, 'c>(
    assistant: &AssistantTurn,
    ctx: RenderContext<'a>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
    mut markup: Markup<'c>,
) -> impl Iterator<Item = AssistantBlock> + use<'a, 'c> {
    let (items, tick) = (assistant.items(), ctx.thinking_tick);
    let blocks = match markup {
        Markup::Plain => {
            project_assistant_blocks_with_live_shell_output(items, tick, live_shell_output)
        }
        Markup::Markdown(_) => {
            project_assistant_blocks(items, tick, live_shell_output, markdown::inline, false)
        }
    };
    blocks.into_iter().map(
        move |ProjectedAssistantBlock {
                  item,
                  block,
                  streaming,
                  ..
              }| AssistantBlock {
            folded: matches!(&block, RenderBlock::ItemCard(card) if card.repeat == Repeat::Folded),
            block: match (&mut markup, &streaming) {
                (Markup::Markdown(code), AssistantBlockStreaming::Answer { response_text }) => {
                    TurnBlock {
                        items: BlockItems::Item(item),
                        lines: markdown::render(response_text, ctx.theme, ctx.width, code),
                        joined: false,
                    }
                }
                _ => turn_block(Some(item), &block, ctx, false),
            },
            streaming,
        },
    )
}

fn wrapped(lines: &[LogicalLine], width: u16) -> Vec<RenderedLine> {
    lines.iter().flat_map(|line| line.rows(width)).collect()
}

/// Only a running thought reads the animation phase and, in Quiet, the clock.
pub fn turn_tick<T: Default>(turn: &Turn, thinking_tick: T) -> T {
    match turn {
        Turn::Assistant(assistant)
            if assistant.items().iter().any(|item| {
                matches!(&**item, Item::Reasoning(r) if r.status() == ReasoningItemStatus::Running)
            }) =>
        {
            thinking_tick
        }
        _ => T::default(),
    }
}

/// Whether live shell output feeds this turn, which makes its lines depend on more than the turn.
pub fn turn_reads_shell_output(
    turn: &Turn,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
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
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
    assignment_banner: bool,
    stop: Option<&CommitBoundary>,
    mut cache: Option<&mut TurnRenderCache>,
) -> RenderedSession {
    let mut rendered = RenderedSession::default();
    let mut stable_prefix_open = true;
    if assignment_banner && let Some(block) = assignment_block(session, ctx) {
        let lines = wrapped(&block.lines, ctx.width);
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
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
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
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
    stop: Option<&CommitBoundary>,
) -> TurnDraft {
    let width = ctx.width;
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
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            let settled = match turn {
                // A Done turn, or one holding a settled User Shell Call, is settled: its lines
                // never change and it is not restored.
                Turn::User(user) => {
                    user.status() == miso_core::types::UserTurnStatus::Done
                        || user.holds_settled_user_shell_call()
                }
                // Only an Accepted result is committed. Pending results are moved behind every
                // later turn on delivery (`Session::select_child_results`) and Submitting ones
                // can revert to Pending, so committing either would duplicate or drop
                // scrollback. They render live and close the stable prefix, as unaccepted user
                // turns do.
                Turn::DelegatedResult(result) => {
                    result.attribution().delivery == miso_core::types::ResultDeliveryState::Accepted
                }
                // Only a settled message is committed: its lines change when it settles, so a
                // sending one renders live and closes the stable prefix, as an unaccepted user
                // turn does. What follows waits for it and is committed after it, in order.
                Turn::DelegatedMessage(message) => message.is_settled(),
                Turn::Assistant(_) | Turn::Summary(_) => true,
            };
            stable_prefix_open &= settled;
            let mut lines = Vec::new();
            for block in unstreamed_blocks(turn, ctx, live_shell_output) {
                let rows = wrapped(&block.lines, width);
                let above = !prior_empty || !lines.is_empty();
                let gap = separator_rows(block.joined, above, rows.len());
                lines.extend(prepend_blank_lines(rows, gap, Style::default(), width));
            }
            if !lines.is_empty() {
                let stable_until = stable_prefix_open.then_some(lines.len());
                out.push(lines, stable_until, whole_turn.clone());
                out.stopped = stop == Some(&whole_turn) && stable_until.is_some();
            }
        }
        Turn::Assistant(assistant) => {
            let blocks = assistant_blocks(assistant, ctx, live_shell_output, Markup::Plain);
            for (block_index, projected) in blocks.enumerate() {
                let AssistantBlock {
                    block,
                    streaming,
                    folded,
                } = projected;
                let block_end = CommitBoundary::Block {
                    turn: turn_index,
                    block: block_index,
                    answer_lines: None,
                };

                let lines = wrapped(&block.lines, width);
                // A folded card in normal keeps its boundary, so normal and verbose
                // name the same blocks.
                if lines.is_empty() && !folded {
                    continue;
                }

                let block_separator_count = separator_rows(
                    block.joined,
                    !prior_empty || !out.lines.is_empty(),
                    lines.len(),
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
            }

            // An open turn can still grow above anything after it, so nothing after it is stable.
            if matches!(
                assistant.status(),
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
            ) {
                stable_prefix_open = false;
            }
        }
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
        .map(|line| crate::text::wrap_words(line, width).len())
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
pub fn plan_line_commit(rendered: &RenderedSession, committed_line_count: usize) -> LineCommitPlan {
    let next_committed_line_count = committed_line_count.max(rendered.stable_line_count);
    LineCommitPlan {
        newly_committed: rendered.range(committed_line_count..next_committed_line_count),
        next_committed_line_count,
    }
}

/// The live lines that fit in `stream_height`. Viewport clipping does not commit or discard the
/// hidden unstable lines.
pub fn visible_tail(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> Vec<RenderedLine> {
    let height = usize::from(stream_height);
    let start = committed_line_count.max(rendered.len().saturating_sub(height));
    rendered.range(start..rendered.len())
}
