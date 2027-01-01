use super::block::{
    LastQueued, LiveOutput, ProjectedAssistantBlock, RenderBlock, RenderedLine, RenderedSession,
    UserBlock, UserBlockState, Verbosity,
};
use super::item::{
    project_assistant_blocks, project_assistant_blocks_with_live_shell_output,
    project_delegated_message_blocks, project_user_blocks,
};
use super::logical::{Fill, LogicalLine, Wrap};
use super::render::{block_lines, prepend_blank_lines, text_lines};
use crate::markdown;
use crate::theme::UiTheme;
use miso_core::types::{
    ApprovedPlan, AssistantTurn, Item, ItemId, ReasoningItemStatus, Session, Turn, UserTurn,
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
    /// The queued message with the hint under it, from [`LastQueued::of`] the session.
    pub last_queued: Option<&'a LastQueued>,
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
            last_queued: None,
        },
        &HashMap::new(),
    )
}

pub(crate) fn render_session_lines_with_live_shell_output(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
) -> RenderedSession {
    render_session(session, ctx, live_shell_output, true, None)
}

/// Renders the session like [`render_session_lines_with_live_shell_output`], replaying each turn
/// whose `Arc` is unchanged since the last render of `cache`.
pub fn render_session_cached(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
    assignment_banner: bool,
    cache: &mut TurnRenderCache,
) -> RenderedSession {
    render_session(
        session,
        ctx,
        live_shell_output,
        assignment_banner,
        Some(cache),
    )
}

/// The turns of earlier renders, so a turn whose `Arc` is unchanged is not projected again.
///
/// A turn's lines depend only on the turn itself, whether lines precede it, the width, the theme,
/// the verbosity, and (for a Running reasoning item) the thinking tick. All of those are part of
/// the key.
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
    tick: usize,
    /// The hint drawn under this turn, which other turns and the Keymap decide.
    last_queued: Option<LastQueued>,
    lines: Arc<[RenderedLine]>,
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
    WorkGroup {
        section: Opened,
        /// Members with a card in Normal or Verbose, including folded repeats.
        cards: Arc<[ItemId]>,
    },
}

impl BlockItems {
    pub(crate) fn target_at(&self, row: usize) -> Option<Opened> {
        if row == 0 || matches!(self, Self::WorkGroup { .. }) {
            self.target()
        } else {
            None
        }
    }

    pub(crate) fn target(&self) -> Option<Opened> {
        match self {
            Self::WorkGroup { section, cards } if !cards.is_empty() => Some(*section),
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

/// A block of a turn in the Transcript, which draws answers from their Markdown.
pub(crate) enum TranscriptBlock {
    Lines(TurnBlock),
    /// An answer, not yet drawn: the Transcript keeps what it drew of a streaming one.
    Answer {
        /// Its first Item.
        item: ItemId,
        source: String,
    },
    /// An approved plan, not yet drawn: the Transcript draws it once.
    Plan {
        item: ItemId,
        plan: ApprovedPlan,
    },
}

/// What a projected block is to the Transcript when it is not a card: it stands alone, outside
/// Work Groups.
pub(super) fn standalone_block(projected: &ProjectedAssistantBlock) -> Option<TranscriptBlock> {
    let item = projected.item;
    match (&projected.answer, &projected.block) {
        (Some(source), _) => Some(TranscriptBlock::Answer {
            item,
            source: source.clone(),
        }),
        (None, RenderBlock::PlanApproved(plan)) => Some(TranscriptBlock::Plan {
            item,
            plan: plan.clone(),
        }),
        (None, _) => None,
    }
}

/// What stands for a turn the Client holds only a marker of (`Session::is_oversized`).
pub(crate) fn oversized_block(ctx: RenderContext<'_>) -> TurnBlock {
    let line = (
        "This turn is too large to show.".to_owned(),
        ctx.theme.muted,
    );
    TurnBlock {
        items: BlockItems::Turn,
        lines: text_lines(std::iter::once(line), "", Wrap::Word, Fill::None),
        joined: false,
    }
}

/// The Transcript's blocks of `turn` in drawn order.
pub(crate) fn turn_blocks(
    turn: &Turn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
    thinking_clock_secs: Option<i64>,
    opened: Option<&HashSet<Opened>>,
) -> Vec<TranscriptBlock> {
    match turn {
        Turn::Assistant(assistant) => {
            if ctx.verbosity != Verbosity::Verbose
                && let Some(opened) = opened
            {
                return super::work_group::transcript_blocks(
                    assistant,
                    ctx,
                    live_shell_output,
                    thinking_clock_secs,
                    opened,
                );
            }
            project_assistant_blocks(
                assistant.items(),
                ctx.thinking_tick,
                live_shell_output,
                markdown::inline,
                false,
            )
            .into_iter()
            .map(|projected| {
                standalone_block(&projected).unwrap_or_else(|| {
                    let item = Some(projected.item);
                    TranscriptBlock::Lines(turn_block(item, &projected.block, ctx, false))
                })
            })
            .collect()
        }
        Turn::User(user) => user_blocks(user, ctx, live_shell_output)
            .map(|(item, block, joined)| match (item, block) {
                (Some(item), RenderBlock::PlanApproved(plan)) => {
                    TranscriptBlock::Plan { item, plan }
                }
                (item, block) => TranscriptBlock::Lines(turn_block(item, &block, ctx, joined)),
            })
            .collect(),
        Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            unstreamed_blocks(turn, ctx, live_shell_output)
                .into_iter()
                .map(TranscriptBlock::Lines)
                .collect()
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
        texts: vec![text],
        state: UserBlockState::Sent,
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

/// A User Turn's blocks, each with whether it is joined: its cards sit right under its text.
fn user_blocks(
    user: &UserTurn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
) -> impl Iterator<Item = (Option<ItemId>, RenderBlock, bool)> {
    project_user_blocks(user, live_shell_output, ctx.last_queued)
        .into_iter()
        .enumerate()
        .map(|(index, (item, block))| {
            // A message under an approved plan is not part of its block.
            let joined = index > 0 && !matches!(block, RenderBlock::UserBlock(_));
            (item, block, joined)
        })
}

/// The blocks of a turn that does not stream: all but an Assistant Turn's.
fn unstreamed_blocks(
    turn: &Turn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
) -> Vec<TurnBlock> {
    match turn {
        Turn::User(user) => user_blocks(user, ctx, live_shell_output)
            .map(|(item, block, joined)| turn_block(item, &block, ctx, joined))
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

/// An Assistant Turn's projected blocks as this non-Transcript renderer draws them: answers as
/// cards, Thoughts as typed.
fn assistant_blocks(
    assistant: &AssistantTurn,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
) -> impl Iterator<Item = TurnBlock> {
    project_assistant_blocks_with_live_shell_output(
        assistant.items(),
        ctx.thinking_tick,
        live_shell_output,
    )
    .into_iter()
    .map(move |ProjectedAssistantBlock { item, block, .. }| {
        turn_block(Some(item), &block, ctx, false)
    })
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

fn render_session(
    session: &Session,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
    assignment_banner: bool,
    mut cache: Option<&mut TurnRenderCache>,
) -> RenderedSession {
    let mut rendered = RenderedSession::default();
    if assignment_banner && let Some(block) = assignment_block(session, ctx) {
        let lines = wrapped(&block.lines, ctx.width);
        rendered.push_segment(lines.into());
    }

    if let Some(cache) = cache.as_deref_mut() {
        cache.reset_for(&ctx);
        cache.entries.truncate(session.turns().len());
    }

    for (turn_index, turn) in session.turns().iter().enumerate() {
        let prior_empty = rendered.len() == 0;
        let tick = turn_tick(turn, ctx.thinking_tick);
        let last_queued = ctx.last_queued.filter(|last| last.is_under(turn.id()));
        let apropos = RenderContext {
            thinking_tick: tick,
            ..ctx
        };
        let cacheable = !turn_reads_shell_output(turn, live_shell_output);
        let oversized = session.is_oversized(turn.id());
        let replay = cache
            .as_deref()
            .filter(|_| cacheable)
            .and_then(|cache| cache.entries.get(turn_index))
            .filter(|entry| {
                Arc::ptr_eq(&entry.turn, turn)
                    && entry.prior_empty == prior_empty
                    && entry.tick == tick
                    && entry.last_queued.as_ref() == last_queued
            })
            .map(|entry| Arc::clone(&entry.lines));
        let lines = match replay {
            Some(lines) => lines,
            None => {
                let lines: Arc<[RenderedLine]> = if oversized {
                    let rows = wrapped(&oversized_block(apropos).lines, ctx.width);
                    let gap = separator_rows(false, !prior_empty, rows.len());
                    prepend_blank_lines(rows, gap, Style::default(), ctx.width).into()
                } else {
                    project_turn(turn, prior_empty, apropos, live_shell_output).into()
                };
                #[cfg(test)]
                if let Some(cache) = cache.as_deref_mut() {
                    cache.projected += 1;
                }
                if let Some(cache) = cache.as_deref_mut().filter(|_| cacheable) {
                    let entry = TurnCacheEntry {
                        turn: Arc::clone(turn),
                        prior_empty,
                        tick,
                        last_queued: last_queued.cloned(),
                        lines: Arc::clone(&lines),
                    };
                    if turn_index < cache.entries.len() {
                        cache.entries[turn_index] = entry;
                    } else {
                        cache.entries.push(entry);
                    }
                }
                lines
            }
        };
        rendered.push_segment(lines);
    }

    rendered
}

/// Projects and wraps one turn, `prior_empty` saying whether any line precedes it.
fn project_turn(
    turn: &Turn,
    prior_empty: bool,
    ctx: RenderContext<'_>,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
) -> Vec<RenderedLine> {
    let width = ctx.width;
    let mut lines = Vec::new();
    match turn {
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            for block in unstreamed_blocks(turn, ctx, live_shell_output) {
                let rows = wrapped(&block.lines, width);
                let above = !prior_empty || !lines.is_empty();
                let gap = separator_rows(block.joined, above, rows.len());
                lines.extend(prepend_blank_lines(rows, gap, Style::default(), width));
            }
        }
        Turn::Assistant(assistant) => {
            for block in assistant_blocks(assistant, ctx, live_shell_output) {
                let rows = wrapped(&block.lines, width);
                let gap =
                    separator_rows(block.joined, !prior_empty || !lines.is_empty(), rows.len());
                lines.extend(prepend_blank_lines(rows, gap, Style::default(), width));
            }
        }
    }
    lines
}
