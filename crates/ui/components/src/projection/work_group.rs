//! A Work Group lasts until the next Answer, answered question or end of the Assistant Turn.

use super::block::{
    BadgeRender, LiveOutput, ProjectedAssistantBlock, RenderBlock, Repeat, Verbosity, Work,
};
use super::commit::{BlockItems, Opened, RenderContext, TurnBlock, turn_block};
use super::item::project_assistant_blocks;
use crate::markdown::{self, HighlightCache};
use super::logical::{Content, Fill, LogicalLine, Wrap};
use super::render::{
    ANSWER_GUTTER, content_width, display_width, hides_detail, summarize_tool_input,
};
use super::runs::mark_runs;
use crate::text::sanitize_terminal_text;
use crate::thinking_indicator::{format_duration, thinking_pulse_frame};
use miso_core::types::{AssistantTurn, ItemId, ToolItemStatus};
use ratatui::style::Style;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub(super) fn transcript_blocks(
    turn: &AssistantTurn,
    ctx: RenderContext<'_>,
    output: &HashMap<ItemId, LiveOutput>,
    thinking_clock_secs: Option<i64>,
    opened: &HashSet<Opened>,
    code: &mut HighlightCache,
) -> Vec<TurnBlock> {
    let quiet = ctx.verbosity == Verbosity::Quiet;
    let mut blocks = project_assistant_blocks(turn.items(), ctx.thinking_tick, output, markdown::inline, quiet);
    let mut drawn = Vec::new();
    for mut group in blocks.chunk_by_mut(|a, b| a.work.is_some() && b.work.is_some()) {
        if quiet && group[0].work.is_some() {
            let header = summary(group, ctx, thinking_clock_secs);
            let expanded = header
                .items
                .target()
                .is_some_and(|target| opened.contains(&target));
            drawn.push(header);
            if !expanded {
                continue;
            }
            group = visible_cards(group);
        }
        if let super::block::AssistantBlockStreaming::Answer { response_text } = &group[0].streaming {
            drawn.push(TurnBlock {
                items: BlockItems::Item(group[0].item),
                lines: markdown::render(response_text, ctx.theme, ctx.width, code),
                joined: false,
            });
        } else {
            draw_members(group, ctx, opened, &mut drawn);
        }
    }
    drawn
}

/// Silent thoughts contribute time but never split a run in Normal. Keep the
/// visible cards in order and mark the runs that joined when the thoughts went.
fn visible_cards(group: &mut [ProjectedAssistantBlock]) -> &mut [ProjectedAssistantBlock] {
    let mut visible = 0;
    for i in 0..group.len() {
        if !matches!(group[i].work, Some(Work::Thought { empty: true, .. })) {
            group.swap(visible, i);
            visible += 1;
        }
    }
    if visible < group.len() {
        mark_runs(&mut group[..visible]);
    }
    &mut group[..visible]
}

/// The projection marks every call before the last as folded. Read up to and including
/// that last card so every header in the expanded run points back to the same call.
fn draw_members(
    group: &[ProjectedAssistantBlock],
    ctx: RenderContext<'_>,
    opened: &HashSet<Opened>,
    drawn: &mut Vec<TurnBlock>,
) {
    for run in group.chunk_by(|previous, _| {
        matches!(&previous.block, RenderBlock::ItemCard(card) if card.repeat == Repeat::Folded)
    }) {
        let last = run.last().expect("a run has a last card");
        let eligible = matches!(last.work, Some(Work::Call(_)))
            && matches!(&last.block, RenderBlock::ItemCard(card) if hides_detail(card));
        let verbosity = if eligible && opened.contains(&Opened::Call(last.item)) {
            Verbosity::Verbose
        } else {
            Verbosity::Normal
        };
        for member in run {
            let mut block = turn_block(Some(member.item), &member.block, RenderContext { verbosity, ..ctx }, false);
            if eligible {
                block.items = BlockItems::Call { item: member.item, owner: last.item };
            }
            drawn.push(block);
        }
    }
}

fn summary(
    group: &[ProjectedAssistantBlock],
    ctx: RenderContext<'_>,
    thinking_clock_secs: Option<i64>,
) -> TurnBlock {
    let mut thought = false;
    let mut running = false;
    let mut duration = None;
    let mut calls = 0;
    let mut failures = Vec::new();
    for member in group {
        let elapsed = match member.work {
            Some(Work::Thinking { since }) => {
                running = true;
                thinking_clock_secs.zip(since).map(|(now, since)| {
                    let start = chrono::DateTime::<chrono::Utc>::from(since).timestamp();
                    let seconds = u64::try_from(now.saturating_sub(start)).unwrap_or(0);
                    Duration::from_secs(seconds)
                })
            }
            Some(Work::Thought { elapsed, .. }) => {
                thought = true;
                elapsed
            }
            Some(Work::Call(status)) => {
                calls += 1;
                if !status.is_open()
                    && status != ToolItemStatus::Completed
                    && let RenderBlock::ItemCard(card) = &member.block
                {
                    let mut name = sanitize_terminal_text(&card.title);
                    if let Some(input) = card.summary.as_deref().and_then(summarize_tool_input) {
                        name.push_str(&format!("({input})"));
                    }
                    let label = BadgeRender::from_status(status).text;
                    // Give the outcome room to stay in one piece on a narrow terminal.
                    let gutter = if content_width(usize::from(ctx.width), display_width("  ⎿  "))
                        < "interrupted".len()
                    {
                        "  "
                    } else {
                        "  ⎿  "
                    };
                    failures.push(line(gutter, format!("{name} {label}"), ctx.theme.badge_bad));
                }
                None
            }
            None => unreachable!("answers and questions are outside Work Groups"),
        };
        if let Some(elapsed) = elapsed {
            let total = duration.get_or_insert(Duration::ZERO);
            *total = total.saturating_add(elapsed);
        }
    }

    let mut lines = Vec::new();
    if thought || running {
        let time = duration.map(|elapsed| format_duration(elapsed.as_secs()));
        let title = if running {
            let pulse = thinking_pulse_frame(ctx.thinking_tick);
            let timer = time.map_or_else(String::new, |time| format!(" ({time})"));
            format!("{pulse} Thinking…{timer}")
        } else {
            time.map_or_else(
                || "+ Thought".into(),
                |time| format!("+ Thought for {time}"),
            )
        };
        lines.push(line("", title, ctx.theme.thinking_accent));
    }
    if calls > 0 {
        let noun = if calls == 1 { "tool" } else { "tools" };
        lines.push(line(
            ANSWER_GUTTER,
            format!("{calls} {noun} called"),
            ctx.theme.item_card_prefix,
        ));
        lines.extend(failures);
    }
    TurnBlock {
        items: BlockItems::WorkGroup {
            first: group[0].item,
            cards: group
                .iter()
                .filter(|member| !matches!(member.work, Some(Work::Thought { empty: true, .. })))
                .map(|member| member.item)
                .collect(),
        },
        lines,
        joined: false,
    }
}

fn line(gutter: &'static str, text: String, style: Style) -> LogicalLine {
    LogicalLine {
        content: Content::Text {
            gutter,
            shows_gutter: true,
            text,
            style,
            wrap: Wrap::Word,
        },
        fill: Fill::After(Style::default()),
    }
}
