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
use crate::ui::theme::default_theme;
use chrono::{DateTime, Utc};
use ratatui::text::Line;
use std::collections::HashMap;
use uuid::Uuid;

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
