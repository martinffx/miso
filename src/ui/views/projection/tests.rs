use super::block::*;
use super::commit::*;
use super::item::*;
use super::render::*;
use super::tool_input::*;
use crate::agent::shell::{ShellOutputChunk, ShellResult};
use crate::agent::types::{
    AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Session, SummaryTurn,
    ToolItem, ToolItemOrigin, ToolItemStatus, Turn, TurnId, TurnStatus, UserTurn, UserTurnStatus,
};
use crate::ui::theme::{UiTheme, default_theme};
use chrono::{DateTime, Utc};
use ratatui::text::Line;
use std::collections::HashMap;
use uuid::Uuid;

struct RenderedBlocks {
    blocks: Vec<RenderBlock>,
}

fn project_session_blocks(session: &Session) -> RenderedBlocks {
    let mut blocks = Vec::new();

    for turn in session.turns() {
        blocks.extend(project_turn_blocks(turn, 0));
    }

    RenderedBlocks { blocks }
}

fn project_turn_blocks(turn: &Turn, thinking_tick: usize) -> Vec<RenderBlock> {
    match turn {
        Turn::User(user) => project_user_blocks(user, &HashMap::new())
            .into_iter()
            .map(|(_, block)| block)
            .collect(),
        Turn::Assistant(assistant) => project_assistant_blocks(assistant.items(), thinking_tick)
            .into_iter()
            .map(|projected| projected.block)
            .collect(),
        Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => Vec::new(),
    }
}

fn project_assistant_blocks(
    items: &imbl::Vector<std::sync::Arc<Item>>,
    thinking_tick: usize,
) -> Vec<ProjectedAssistantBlock> {
    project_assistant_blocks_with_live_shell_output(items, thinking_tick, &HashMap::new())
        .into_iter()
        .map(|(_, projected)| projected)
        .collect()
}

fn render_blocks_to_lines(
    blocks: &RenderedBlocks,
    theme: &UiTheme,
    width: u16,
    verbosity: Verbosity,
) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &blocks.blocks {
        let logical_lines = block_lines(block, theme, width, verbosity);
        lines.extend(logical_lines.into_iter().flat_map(|line| line.rows(width)));
    }

    lines
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn user_turn(id: TurnId, text: &str) -> Turn {
    user_turn_with_items(id, &[text], UserTurnStatus::Done)
}

fn user_turn_with_items(id: TurnId, items: &[&str], status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(id, timestamp(), items, status))
}

fn assistant_turn(status: TurnStatus, chunks: &[&str]) -> Turn {
    assistant_turn_with_items(
        status,
        chunks
            .iter()
            .map(|text| Item::Response(ResponseItem::for_test(text)))
            .collect(),
    )
}

fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

fn thinking_item(text: &str, status: ReasoningItemStatus) -> Item {
    Item::Reasoning(ReasoningItem::new(text, status))
}

fn summary_turn(text: &str) -> Turn {
    Turn::Summary(SummaryTurn::for_test(timestamp(), text))
}

fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

fn trimmed_line_texts(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.to_string().trim_end().to_string())
        .collect()
}

fn first_span_style(line: &Line<'static>) -> ratatui::style::Style {
    line.spans
        .first()
        .map(|span| span.style)
        .unwrap_or_default()
}

fn line_background(line: &Line<'static>) -> Option<ratatui::style::Color> {
    line.style.bg
}

mod delegated_messages;
mod header_key_arguments;
mod item_cards_and_blocks;
mod logical_lines;
mod projection_cache;
mod question_card_wrapping;
mod question_history;
mod repeated_calls;
mod shell_output;
mod shell_tail;
mod skill_and_todo_receipts;
mod stable_prefix_and_commit_plan;
mod streaming_stability_and_card_rendering;
mod verbosity;
mod wrapping_and_margins;
