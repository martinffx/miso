//! A Work Group lasts until the next Answer, answered question or end of the Assistant Turn.

use super::block::{
    BadgeRender, LiveOutput, ProjectedAssistantBlock, RenderBlock, Repeat, Verbosity, Work,
};
use super::commit::{BlockItems, Opened, RenderContext, TranscriptBlock, TurnBlock, turn_block};
use super::item::project_assistant_blocks;
use super::logical::{Content, Fill, LogicalLine, Wrap};
use super::render::{
    content_width, display_width, hides_detail, item_card_lines, summarize_tool_input,
};
use crate::markdown;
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
) -> Vec<TranscriptBlock> {
    let quiet = ctx.verbosity == Verbosity::Quiet;
    let blocks = project_assistant_blocks(
        turn.items(),
        ctx.thinking_tick,
        output,
        markdown::inline,
        quiet,
    );
    let mut drawn = Vec::new();
    for group in blocks.chunk_by(|a, b| a.work.is_some() && b.work.is_some()) {
        if !quiet || group[0].work.is_none() {
            if let super::block::AssistantBlockStreaming::Answer { response_text } =
                &group[0].streaming
            {
                drawn.push(TranscriptBlock::Answer {
                    item: group[0].item,
                    source: response_text.clone(),
                });
            } else {
                draw_members(group, ctx, opened, &mut drawn);
            }
            continue;
        }

        // Each section keeps the identity of its first member as the turn streams.
        let start = drawn.len();
        let thoughts = group
            .iter()
            .find(|m| !is_call(m))
            .map(|m| Opened::Thoughts(m.item));
        let tools = group
            .iter()
            .find(|m| is_call(m))
            .map(|m| Opened::Tools(m.item));
        for section in thoughts.into_iter().chain(tools) {
            let expanded = opened.contains(&section);
            let members = group
                .iter()
                .filter(|m| is_call(m) == matches!(section, Opened::Tools(_)));
            let mut header = summary(members.clone(), section, ctx, thinking_clock_secs, expanded);
            header.joined = drawn.len() > start;
            drawn.push(TranscriptBlock::Lines(header));
            if expanded {
                for member in members.filter(|member| visible(member)) {
                    let card = draw_card(member, member, ctx, opened);
                    drawn.push(TranscriptBlock::Lines(card));
                }
            }
        }
    }
    drawn
}

fn is_call(member: &ProjectedAssistantBlock) -> bool {
    matches!(member.work, Some(Work::Call(_)))
}

fn visible(member: &ProjectedAssistantBlock) -> bool {
    match &member.block {
        RenderBlock::ItemCard(card) => is_call(member) || !card.title.is_empty(),
        _ => false,
    }
}

/// The projection marks every call before the last as folded. Read up to and including
/// that last card so every header in the expanded run points back to the same call.
fn draw_members(
    group: &[ProjectedAssistantBlock],
    ctx: RenderContext<'_>,
    opened: &HashSet<Opened>,
    drawn: &mut Vec<TranscriptBlock>,
) {
    for run in group.chunk_by(|previous, _| {
        matches!(&previous.block, RenderBlock::ItemCard(card) if card.repeat == Repeat::Folded)
    }) {
        let last = run.last().expect("a run has a last card");
        let cards = run.iter().map(|member| draw_card(member, last, ctx, opened));
        drawn.extend(cards.map(TranscriptBlock::Lines));
    }
}

fn draw_card(
    member: &ProjectedAssistantBlock,
    owner: &ProjectedAssistantBlock,
    ctx: RenderContext<'_>,
    opened: &HashSet<Opened>,
) -> TurnBlock {
    let RenderBlock::ItemCard(card) = &member.block else {
        return turn_block(Some(member.item), &member.block, ctx, false);
    };
    let disclosure = match &owner.block {
        RenderBlock::ItemCard(last) if hides_detail(last) => {
            Some(opened.contains(&Opened::Call(owner.item)))
        }
        _ => None,
    };
    let items = if disclosure.is_some() {
        BlockItems::Call {
            item: member.item,
            owner: owner.item,
        }
    } else {
        BlockItems::Item(member.item)
    };
    let level = if member.work.is_some() {
        ctx.verbosity
    } else {
        Verbosity::Normal
    };
    TurnBlock {
        items,
        lines: item_card_lines(card, ctx.theme, ctx.width, level, disclosure),
        joined: level == Verbosity::Quiet,
    }
}

fn summary<'a>(
    members: impl Iterator<Item = &'a ProjectedAssistantBlock>,
    section: Opened,
    ctx: RenderContext<'_>,
    thinking_clock_secs: Option<i64>,
    expanded: bool,
) -> TurnBlock {
    let mut thought = false;
    let mut running = false;
    let mut duration = None;
    let mut calls = 0;
    let mut failures = Vec::new();
    let mut cards = Vec::new();
    for member in members {
        if visible(member) {
            cards.push(member.item);
        }
        let elapsed = match member.work {
            Some(Work::Thinking { since }) => {
                running = true;
                thinking_clock_secs.zip(since).map(|(now, since)| {
                    let start = chrono::DateTime::<chrono::Utc>::from(since).timestamp();
                    let seconds = u64::try_from(now.saturating_sub(start)).unwrap_or(0);
                    Duration::from_secs(seconds)
                })
            }
            Some(Work::Thought { elapsed }) => {
                thought = true;
                elapsed
            }
            Some(Work::Call(status)) => {
                calls += 1;
                if !expanded
                    && !status.is_open()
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

    let gutter = if cards.is_empty() {
        ""
    } else if expanded {
        "▾ "
    } else {
        "▸ "
    };
    let mut lines = Vec::new();
    if thought || running {
        let time = duration.map(|elapsed| format_duration(elapsed.as_secs()));
        let title = if running {
            let pulse = thinking_pulse_frame(ctx.thinking_tick);
            let timer = time.map_or_else(String::new, |time| format!(" ({time})"));
            format!("{pulse} Thinking…{timer}")
        } else {
            time.map_or_else(|| "Thought".into(), |time| format!("Thought for {time}"))
        };
        lines.push(line(gutter, title, ctx.theme.thinking_accent));
    }
    if calls > 0 {
        let noun = if calls == 1 { "tool" } else { "tools" };
        lines.push(line(
            gutter,
            format!("{calls} {noun} called"),
            ctx.theme.item_card_prefix,
        ));
        lines.extend(failures);
    }
    TurnBlock {
        items: BlockItems::WorkGroup {
            section,
            cards: cards.into(),
        },
        lines,
        joined: false,
    }
}

fn line(gutter: &'static str, text: String, style: Style) -> LogicalLine {
    LogicalLine::new(
        Content::Text {
            gutter,
            shows_gutter: true,
            text,
            style,
            wrap: Wrap::Word,
        },
        Fill::After(Style::default()),
    )
}
