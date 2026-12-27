//! The transcript's layouts, kept between frames: only a turn that changed is laid out again.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/layout.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it is keyed by the Session's turns as
//! the scrollback render cache is, so nothing is weighed or evicted. Images, disclosure and
//! summaries are left out.

use super::position::{Entry, EntryKey, TranscriptLayout};
use super::text::TextLayout;
use crate::agent::protocol::AgentError;
use crate::agent::types::{DelegationMetadata, ItemId, ResultDeliveryState, Session, Turn};
use crate::identity::Same;
use crate::ui::components::Memo;
use crate::ui::components::projection::{
    Content, Fill, LiveOutput, LogicalLine, RenderContext, TurnBlock, Verbosity, assignment_block,
    turn_blocks, turn_reads_shell_output, turn_tick,
};
use crate::ui::components::text::sanitize_terminal_text;
use crate::ui::components::theme::UiTheme;
use crate::ui::components::tool_progress::tool_progress_output;
use ratatui::text::{Line, Span};
use std::collections::HashMap;
use std::sync::Arc;

/// What the transcript's layout depends on.
#[derive(Clone)]
pub(crate) struct TranscriptProps {
    pub(crate) session: Session,
    pub(crate) theme: UiTheme,
    pub(crate) width: u16,
    /// The animation tick, or 0 when nothing on screen animates.
    pub(crate) thinking_tick: usize,
    pub(crate) verbosity: Verbosity,
    /// The clock in whole Unix seconds, for a running shell's timer; `None` while no shell runs.
    pub(crate) clock_secs: Option<i64>,
}

impl Same for TranscriptProps {
    fn same(&self, other: &Self) -> bool {
        self.session.same(&other.session)
            && self.theme == other.theme
            && self.width == other.width
            && self.thinking_tick == other.thinking_tick
            && self.verbosity == other.verbosity
            && self.clock_secs == other.clock_secs
    }
}

#[derive(Default)]
pub(crate) struct TranscriptCache {
    laid: Memo<TranscriptProps, TranscriptLayout>,
    blocks: Blocks,
}

impl TranscriptCache {
    /// The rows that come before everything the Session says: the startup banner.
    pub(crate) fn set_banner(&mut self, lines: Vec<Line<'static>>) {
        // A banner row is one unwrapped row at any width, so it is laid out here, once.
        let block = TurnBlock {
            item: None,
            lines: lines.into_iter().map(|line| clipped(line.spans)).collect(),
            joined: false,
        };
        self.blocks.banner = Some(Block::new(block, 0));
        self.laid = Memo::default();
    }

    pub(crate) fn lay_out(&mut self, props: TranscriptProps) -> &TranscriptLayout {
        self.laid.get(props, |props| self.blocks.lay_out(props))
    }

    /// Every row, the banner first, however far that is past what a view can hold.
    pub(crate) fn every_row(&mut self, props: TranscriptProps) -> Vec<Line<'static>> {
        self.lay_out(props)
            .entries()
            .iter()
            .flat_map(|placed| {
                std::iter::repeat_n(Line::default(), placed.gap)
                    .chain(placed.entry.layout.rows().iter().cloned())
            })
            .collect()
    }

    /// The layout as last made, so that a key moves through the rows on screen.
    pub(crate) fn laid_out(&self) -> Option<&TranscriptLayout> {
        self.laid.cached()
    }
}

/// The layouts of the last pass, by what they were made from.
#[derive(Default)]
struct Blocks {
    drawn_with: Option<(u16, UiTheme, Verbosity)>,
    /// Kept when the rest is dropped.
    banner: Option<Block>,
    assignment: Option<(DelegationMetadata, Block)>,
    turns: Vec<CachedTurn>,
    error: Option<(Arc<AgentError>, Block)>,
}

#[derive(Clone)]
struct Block {
    item: Option<ItemId>,
    joined: bool,
    layout: Arc<TextLayout>,
}

impl Block {
    fn new(block: TurnBlock, width: u16) -> Self {
        Self {
            item: block.item,
            joined: block.joined,
            layout: Arc::new(TextLayout::new(block.lines, width)),
        }
    }

    fn entry(&self, key: EntryKey, turn_index: usize, movable: bool) -> Entry {
        Entry {
            key,
            turn_index,
            movable,
            joined: self.joined,
            layout: Arc::clone(&self.layout),
        }
    }
}

struct CachedTurn {
    /// The turn the blocks show, held so its pointer stays unique to it. `None` when live shell
    /// output fed them too, so they are not reused.
    turn: Option<Arc<Turn>>,
    tick: usize,
    blocks: Vec<Block>,
}

impl CachedTurn {
    fn new(
        turn: &Arc<Turn>,
        ctx: RenderContext<'_>,
        live_shell_output: &HashMap<ItemId, LiveOutput>,
    ) -> Self {
        let reads_shell_output = turn_reads_shell_output(turn, live_shell_output);
        Self {
            turn: (!reads_shell_output).then(|| Arc::clone(turn)),
            tick: ctx.thinking_tick,
            blocks: turn_blocks(turn, ctx, live_shell_output)
                .into_iter()
                .map(|block| Block::new(block, ctx.width))
                .collect(),
        }
    }
}

impl Blocks {
    fn lay_out(&mut self, props: &TranscriptProps) -> TranscriptLayout {
        let drawn_with = (props.width, props.theme.clone(), props.verbosity);
        if self.drawn_with.as_ref() != Some(&drawn_with) {
            *self = Self {
                drawn_with: Some(drawn_with),
                banner: self.banner.take(),
                ..Self::default()
            };
        }
        let session = &props.session;
        let ctx = RenderContext {
            theme: &props.theme,
            width: props.width,
            thinking_tick: props.thinking_tick,
            verbosity: props.verbosity,
        };
        self.lay_out_assignment(session, ctx);
        self.lay_out_turns(session, ctx, props.clock_secs);
        self.lay_out_error(session, ctx.width);
        self.entries(session)
    }

    fn lay_out_assignment(&mut self, session: &Session, ctx: RenderContext<'_>) {
        let delegation = session.delegation();
        if self.assignment.as_ref().map(|(of, _)| of) == delegation {
            return;
        }
        self.assignment = delegation
            .cloned()
            .zip(assignment_block(session, ctx))
            .map(|(of, block)| (of, Block::new(block, ctx.width)));
    }

    fn lay_out_turns(&mut self, session: &Session, ctx: RenderContext<'_>, clock: Option<i64>) {
        let live_shell_output = tool_progress_output(session, clock);
        let mut cached = std::mem::take(&mut self.turns).into_iter();
        self.turns = session
            .turns()
            .iter()
            .map(|turn| {
                let ctx = RenderContext {
                    thinking_tick: turn_tick(turn, ctx.thinking_tick),
                    ..ctx
                };
                cached
                    .next()
                    .filter(|cached| {
                        cached.turn.as_ref().is_some_and(|of| Arc::ptr_eq(of, turn))
                            && cached.tick == ctx.thinking_tick
                            && !turn_reads_shell_output(turn, &live_shell_output)
                    })
                    .unwrap_or_else(|| CachedTurn::new(turn, ctx, &live_shell_output))
            })
            .collect();
    }

    /// Only a Subagent's error is a row: the root's shows in the Activity Row.
    fn lay_out_error(&mut self, session: &Session, width: u16) {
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
            let line = clipped(Line::from(sanitize_terminal_text(&error.to_string())).spans);
            let block = TurnBlock {
                item: None,
                lines: vec![line],
                joined: true,
            };
            (Arc::clone(error), Block::new(block, width))
        });
    }

    fn entries(&self, session: &Session) -> TranscriptLayout {
        let banner = self
            .banner
            .iter()
            .map(|block| block.entry(EntryKey::Banner, 0, false));
        let assignment = self
            .assignment
            .iter()
            .map(|(_, block)| block.entry(EntryKey::Assignment, 0, false));
        let turns = session
            .turns()
            .iter()
            .zip(&self.turns)
            .enumerate()
            .flat_map(|(index, (turn, cached))| {
                // A Submitting result can revert, and then moves with the next delivery.
                let movable = matches!(
                    &**turn,
                    Turn::DelegatedResult(result)
                        if result.attribution().delivery != ResultDeliveryState::Accepted
                );
                cached.blocks.iter().map(move |block| {
                    let key = EntryKey::Turn {
                        turn: turn.id(),
                        item: block.item,
                    };
                    block.entry(key, index, movable)
                })
            });
        let error = self
            .error
            .iter()
            .map(|(_, block)| block.entry(EntryKey::Error, session.turns().len(), false));
        TranscriptLayout::new(banner.chain(assignment).chain(turns).chain(error))
    }
}

/// One row of `spans`, never wrapped.
fn clipped(spans: Vec<Span<'static>>) -> LogicalLine {
    LogicalLine {
        content: Content::Spans {
            prefix: Vec::new(),
            text: spans,
        },
        fill: Fill::None,
    }
}
