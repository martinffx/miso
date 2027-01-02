//! The transcript's layouts, kept between frames: only a turn that changed is laid out again.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/layout.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it is keyed by the Session's turns as
//! the session render cache is, so nothing is weighed or evicted. Images and history pages
//! are left out.

use super::answer::Answer;
use super::position::{Entry, EntryKey, TranscriptLayout};
use super::text::TextLayout;
use crate::Memo;
use crate::markdown::HighlightCache;
use crate::projection::{
    BlockItems, Content, Fill, LastQueued, LiveOutput, LogicalLine, Opened, RenderContext,
    TranscriptBlock, TurnBlock, Verbosity, Wrap, assignment_block, oversized_block, plan_lines,
    text_lines, turn_blocks, turn_reads_shell_output, turn_tick,
};
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use crate::tool_progress::tool_progress_output;
use miso_core::identity::Same;
use miso_core::protocol::AgentError;
use miso_core::types::{
    ApprovedPlan, DelegationMetadata, Excerpt, ItemId, ResultDeliveryState, Turn, TurnId,
};
use miso_core::view_state::EdgeLoad;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use two_face::theme::EmbeddedThemeName;

/// What the transcript's layout depends on.
#[derive(Clone)]
pub struct TranscriptProps {
    pub session: Excerpt,
    pub theme: UiTheme,
    pub width: u16,
    /// The animation tick, or 0 when nothing on screen animates.
    pub thinking_tick: usize,
    pub verbosity: Verbosity,
    /// Local detail visible in this pane.
    pub opened: Option<Arc<HashSet<Opened>>>,
    /// The clock in whole Unix seconds, for a running shell's timer; `None` while no shell runs.
    pub clock_secs: Option<i64>,
    /// The frame's Unix second while a quiet Work Group is thinking.
    pub thinking_clock_secs: Option<i64>,
    /// The key the hint under a queued message names.
    pub send_key: Option<Arc<str>>,
    /// How the loads of missing turns have got on, by the turn each is before.
    pub edges: Arc<HashMap<TurnId, EdgeLoad>>,
}

impl Same for TranscriptProps {
    fn same(&self, other: &Self) -> bool {
        self.session.same(&other.session)
            && self.theme == other.theme
            && self.width == other.width
            && self.thinking_tick == other.thinking_tick
            && self.verbosity == other.verbosity
            && self.opened.same(&other.opened)
            && self.clock_secs == other.clock_secs
            && self.thinking_clock_secs == other.thinking_clock_secs
            && self.send_key == other.send_key
            && Arc::ptr_eq(&self.edges, &other.edges)
    }
}

#[derive(Default)]
pub struct TranscriptCache {
    laid: Memo<TranscriptProps, TranscriptLayout>,
    blocks: Blocks,
    code: Highlighted,
}

/// The highlighted code of each turn as last laid out. It outlives the layouts: only the syntax
/// theme decides its colours.
#[derive(Default)]
struct Highlighted {
    theme: Option<EmbeddedThemeName>,
    turns: HashMap<TurnId, HighlightCache>,
}

impl TranscriptCache {
    /// The rows that come before everything the Session says: the startup banner.
    pub fn set_banner(&mut self, lines: Vec<Line<'static>>) {
        // A banner row is one unwrapped row at any width, so it is laid out here, once.
        let block = TurnBlock {
            items: BlockItems::Turn,
            lines: lines.into_iter().map(|line| clipped(line.spans)).collect(),
            joined: false,
        };
        self.blocks.banner = Some(Block::new(block, 0));
        self.laid = Memo::default();
    }

    pub fn lay_out(&mut self, props: TranscriptProps) -> &TranscriptLayout {
        self.laid
            .get(props, |props| self.blocks.lay_out(props, &mut self.code))
    }

    /// Every row, the banner first, however far that is past what a view can hold.
    pub fn every_row(&mut self, props: TranscriptProps) -> Vec<Line<'static>> {
        // What is missing before the first turn, its owner says in its own words.
        let front = props.session.turns().front().map(|turn| turn.id());
        self.lay_out(props)
            .entries()
            .iter()
            .filter(|placed| front.is_none_or(|id| placed.entry.key != EntryKey::Gap(id)))
            .flat_map(|placed| {
                std::iter::repeat_n(Line::default(), placed.gap).chain(
                    placed
                        .entry
                        .layout
                        .rows()
                        .iter()
                        .map(|row| Line::clone(row)),
                )
            })
            .collect()
    }

    /// The layout as last made, so that a key moves through the rows on screen.
    pub fn laid_out(&self) -> Option<&TranscriptLayout> {
        self.laid.cached()
    }
}

/// The layouts of the last pass, by what they were made from.
#[derive(Default)]
struct Blocks {
    drawn_with: Option<(u16, UiTheme, Verbosity)>,
    opened: Option<Arc<HashSet<Opened>>>,
    /// Kept when the rest is dropped.
    banner: Option<Block>,
    assignment: Option<(DelegationMetadata, Block)>,
    turns: Vec<CachedTurn>,
    error: Option<(Arc<AgentError>, Block)>,
}

struct Block {
    items: BlockItems,
    joined: bool,
    laid: Laid,
}

enum Laid {
    Once(Arc<TextLayout>),
    /// Kept for its next update to build on.
    Answer(Answer),
    /// Kept with its plan, which can be large, so a changed turn does not draw it again.
    Plan(Box<ApprovedPlan>, Arc<TextLayout>),
}

impl Block {
    fn new(block: TurnBlock, width: u16) -> Self {
        Self {
            items: block.items,
            joined: block.joined,
            laid: Laid::Once(Arc::new(TextLayout::new(block.lines, width))),
        }
    }

    fn entry(&self, key: EntryKey, movable: bool) -> Entry {
        Entry {
            key,
            items: self.items.clone(),
            movable,
            joined: self.joined,
            layout: Arc::clone(match &self.laid {
                Laid::Once(layout) | Laid::Plan(_, layout) => layout,
                Laid::Answer(answer) => answer.layout(),
            }),
        }
    }
}

struct CachedTurn {
    id: TurnId,
    /// The turn the blocks show, held so its pointer stays unique to it. `None` when live shell
    /// output fed them too, so they are not reused.
    turn: Option<Arc<Turn>>,
    tick: usize,
    thinking_clock_secs: Option<i64>,
    /// The hint drawn under this turn.
    last_queued: Option<LastQueued>,
    blocks: Vec<Block>,
}

impl CachedTurn {
    /// Opening a header changes only the turn it belongs to. Compare targets
    /// only when an event has actually changed this pane's set.
    fn same_detail(
        &self,
        before: &Option<Arc<HashSet<Opened>>>,
        after: &Option<Arc<HashSet<Opened>>>,
    ) -> bool {
        if before.same(after) {
            return true;
        }
        let (Some(before), Some(after)) = (before, after) else {
            return false;
        };
        self.blocks
            .iter()
            .filter_map(|block| block.items.target())
            .all(|target| before.contains(&target) == after.contains(&target))
    }

    /// Lays `turn` out, its answers and plan building on those of `earlier`, the blocks of its last
    /// layout.
    fn new(
        (turn, oversized): (&Arc<Turn>, bool),
        earlier: Vec<Block>,
        ctx: RenderContext<'_>,
        live_shell_output: &HashMap<ItemId, LiveOutput>,
        thinking_clock_secs: Option<i64>,
        opened: Option<&HashSet<Opened>>,
        code: &mut HighlightCache,
    ) -> Self {
        let reads_shell_output = turn_reads_shell_output(turn, live_shell_output);
        let mut earlier = earlier.into_iter();
        let blocks = if oversized {
            vec![TranscriptBlock::Lines(oversized_block(ctx))]
        } else {
            turn_blocks(turn, ctx, live_shell_output, thinking_clock_secs, opened)
        };
        let blocks = blocks
            .into_iter()
            .map(|block| match block {
                TranscriptBlock::Lines(block) => Block::new(block, ctx.width),
                TranscriptBlock::Answer { item, source } => {
                    let earlier = earlier
                        .find(|block| matches!(block.items, BlockItems::Item(of) if of == item));
                    let earlier = match earlier.map(|block| block.laid) {
                        Some(Laid::Answer(answer)) => Some(answer),
                        _ => None,
                    };
                    let answer = Answer::new(&source, earlier, ctx.theme, ctx.width, code);
                    Block {
                        items: BlockItems::Item(item),
                        joined: false,
                        laid: Laid::Answer(answer),
                    }
                }
                TranscriptBlock::Plan { item, plan } => {
                    let earlier = earlier
                        .find(|block| matches!(block.items, BlockItems::Item(of) if of == item));
                    let layout = match earlier.map(|block| block.laid) {
                        Some(Laid::Plan(of, layout)) if *of == plan => layout,
                        _ => {
                            let lines = plan_lines(&plan, ctx.theme, ctx.width, code);
                            Arc::new(TextLayout::new(lines, ctx.width))
                        }
                    };
                    Block {
                        items: BlockItems::Item(item),
                        joined: false,
                        laid: Laid::Plan(Box::new(plan), layout),
                    }
                }
            })
            .collect();
        code.keep();
        Self {
            id: turn.id(),
            turn: (!reads_shell_output).then(|| Arc::clone(turn)),
            tick: ctx.thinking_tick,
            thinking_clock_secs,
            last_queued: ctx
                .last_queued
                .filter(|last| last.is_under(turn.id()))
                .cloned(),
            blocks,
        }
    }
}

impl Blocks {
    fn lay_out(&mut self, props: &TranscriptProps, code: &mut Highlighted) -> TranscriptLayout {
        let theme = Some(props.theme.markdown.code_theme);
        if code.theme != theme {
            *code = Highlighted {
                theme,
                turns: HashMap::new(),
            };
        }
        let drawn_with = (props.width, props.theme.clone(), props.verbosity);
        if self.drawn_with.as_ref() != Some(&drawn_with) {
            *self = Self {
                drawn_with: Some(drawn_with),
                banner: self.banner.take(),
                ..Self::default()
            };
        }
        let session = &props.session;
        let last_queued = LastQueued::of(session, props.send_key.as_ref());
        let ctx = RenderContext {
            theme: &props.theme,
            width: props.width,
            thinking_tick: props.thinking_tick,
            verbosity: props.verbosity,
            last_queued: last_queued.as_ref(),
        };
        self.lay_out_assignment(session, ctx);
        self.lay_out_turns(props, ctx, &mut code.turns);
        self.lay_out_error(session, ctx.width);
        self.entries(props)
    }

    fn lay_out_assignment(&mut self, session: &Excerpt, ctx: RenderContext<'_>) {
        let delegation = session.delegation();
        if self.assignment.as_ref().map(|(of, _)| of) == delegation {
            return;
        }
        self.assignment = delegation
            .cloned()
            .zip(assignment_block(session, ctx))
            .map(|(of, block)| (of, Block::new(block, ctx.width)));
    }

    fn lay_out_turns(
        &mut self,
        props: &TranscriptProps,
        ctx: RenderContext<'_>,
        code: &mut HashMap<TurnId, HighlightCache>,
    ) {
        let session = &props.session;
        let live_shell_output = tool_progress_output(session, props.clock_secs);
        // By id: turns load and drop anywhere. One no longer held goes with its layout.
        let mut cached: HashMap<TurnId, CachedTurn> = std::mem::take(&mut self.turns)
            .into_iter()
            .map(|turn| (turn.id, turn))
            .collect();
        // Only the turns the Session still holds keep their code.
        let mut earlier = std::mem::take(code);
        self.turns = session
            .turns()
            .iter()
            .map(|turn| {
                let (thinking_tick, thinking_clock_secs) =
                    turn_tick(turn, (ctx.thinking_tick, props.thinking_clock_secs));
                let ctx = RenderContext {
                    thinking_tick,
                    ..ctx
                };
                let mut highlighted = earlier.remove(&turn.id()).unwrap_or_default();
                let unchanged = |cached: &CachedTurn| {
                    cached.turn.as_ref().is_some_and(|of| Arc::ptr_eq(of, turn))
                        && cached.tick == ctx.thinking_tick
                        && cached.thinking_clock_secs == thinking_clock_secs
                        && cached.last_queued.as_ref()
                            == ctx.last_queued.filter(|last| last.is_under(turn.id()))
                        && cached.same_detail(&self.opened, &props.opened)
                        && !turn_reads_shell_output(turn, &live_shell_output)
                };
                let laid = match cached.remove(&turn.id()) {
                    Some(cached) if unchanged(&cached) => cached,
                    earlier => {
                        let earlier = earlier.map(|cached| cached.blocks).unwrap_or_default();
                        CachedTurn::new(
                            (turn, session.is_oversized(turn.id())),
                            earlier,
                            ctx,
                            &live_shell_output,
                            thinking_clock_secs,
                            props.opened.as_deref(),
                            &mut highlighted,
                        )
                    }
                };
                code.insert(turn.id(), highlighted);
                laid
            })
            .collect();
        self.opened = props.opened.clone();
    }

    /// Only a Subagent's error is drawn here: the root's shows in the Activity Row.
    fn lay_out_error(&mut self, session: &Excerpt, width: u16) {
        let error = session.delegation().and(session.live().error());
        let kept = match (&self.error, error) {
            (Some((of, _)), Some(error)) => Arc::ptr_eq(of, error),
            (None, None) => true,
            _ => false,
        };
        if kept {
            return;
        }
        self.error = error.map(|error| {
            let text = sanitize_terminal_text(&error.to_string());
            let lines = text
                .trim_end()
                .split('\n')
                .map(|line| (line.to_string(), Style::default()));
            let lines = text_lines(lines, "", Wrap::Word, Fill::None);
            let block = TurnBlock {
                items: BlockItems::Turn,
                lines,
                joined: true,
            };
            (Arc::clone(error), Block::new(block, width))
        });
    }

    fn entries(&self, props: &TranscriptProps) -> TranscriptLayout {
        let session = &props.session;
        let banner = self
            .banner
            .iter()
            .map(|block| block.entry(EntryKey::Banner, false));
        let assignment = self
            .assignment
            .iter()
            .map(|(_, block)| block.entry(EntryKey::Assignment, false));
        let turns = session
            .turns()
            .iter()
            .zip(&self.turns)
            .flat_map(|(turn, cached)| {
                let id = turn.id();
                let gap = session
                    .gap_before(id)
                    .then(|| gap_entry(id, props.edges.get(&id), &props.theme, props.width));
                // A Submitting result can revert, and then moves with the next delivery.
                let movable = matches!(
                    &**turn,
                    Turn::DelegatedResult(result)
                        if result.attribution().delivery != ResultDeliveryState::Accepted
                );
                let blocks = cached.blocks.iter().map(move |block| {
                    let turn = turn.id();
                    let key = match &block.items {
                        BlockItems::Turn => EntryKey::Turn { turn, item: None },
                        BlockItems::Item(item) | BlockItems::Call { item, .. } => EntryKey::Turn {
                            turn,
                            item: Some(*item),
                        },
                        BlockItems::WorkGroup { section, .. } => EntryKey::WorkGroup {
                            turn,
                            first: section.first(),
                        },
                    };
                    block.entry(key, movable)
                });
                gap.into_iter().chain(blocks)
            });
        let error = self
            .error
            .iter()
            .map(|(_, block)| block.entry(EntryKey::Error, false));
        TranscriptLayout::new(banner.chain(assignment).chain(turns).chain(error))
    }
}

/// The line that stands where turns are not held, before turn `turn`. It is one row whatever it
/// says, so that no row below it moves as it changes.
fn gap_entry(turn: TurnId, load: Option<&EdgeLoad>, theme: &UiTheme, width: u16) -> Entry {
    let words = match load {
        None => "⋯ turns not loaded".to_owned(),
        Some(EdgeLoad::Loading) => "⋯ loading turns".to_owned(),
        Some(EdgeLoad::Failed(reason)) => {
            let reason = sanitize_terminal_text(reason).replace('\n', " ");
            format!("⋯ could not load turns (scroll to retry): {reason}")
        }
    };
    let line = clipped(vec![Span::styled(words, theme.muted)]);
    Entry {
        key: EntryKey::Gap(turn),
        items: BlockItems::Turn,
        movable: false,
        joined: false,
        layout: Arc::new(TextLayout::new(vec![line], width)),
    }
}

/// One row of `spans`, never wrapped.
fn clipped(spans: Vec<Span<'static>>) -> LogicalLine {
    let content = Content::Spans {
        prefix: Vec::new(),
        text: spans,
    };
    LogicalLine::new(content, Fill::None)
}
