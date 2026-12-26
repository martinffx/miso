#[cfg(test)]
use super::block::RenderedBlocks;
use super::block::{
    AnswerBlock, AssistantBlockStreaming, BadgeRender, CardMarker, ItemCard, ItemKind, LiveOutput,
    ParagraphBlock, PreBlock, ProjectedAssistantBlock, RenderBlock, RenderedContentBlock,
    RenderedPreLine, RenderedPreLineKind, Repeat, ShellTail, UserBlock,
};
use super::render::summarize_tool_input;
use super::runs::{SKILL_TITLE_PREFIX, mark_runs};
use super::tool_input::{QuestionPayload, SkillFields, ToolHeader};
use crate::agent::shell::{ShellOutputChunk, ShellResult};
use crate::agent::types::{
    DelegatedMessageStatus, DelegatedMessageTurn, Item, MessageContent, ReasoningItemStatus,
    ToolItemStatus, ToolKind, UserTurn, UserTurnStatus,
};
#[cfg(test)]
use crate::agent::types::{Session, Turn};
use crate::ui::views::text::sanitize_terminal_text;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct AssistantProjectionState {
    empty_response_before: bool,
}

#[cfg(test)]
pub(crate) fn project_session_blocks(session: &Session) -> RenderedBlocks {
    let mut blocks = Vec::new();

    for turn in session.turns() {
        blocks.extend(project_turn_blocks(turn, 0));
    }

    RenderedBlocks { blocks }
}

#[cfg(test)]
fn project_turn_blocks(turn: &Turn, thinking_tick: usize) -> Vec<RenderBlock> {
    match turn {
        Turn::User(user) => project_user_blocks(user, &HashMap::new()),
        Turn::Assistant(assistant) => project_assistant_blocks(assistant.items(), thinking_tick)
            .into_iter()
            .map(|projected| projected.block)
            .collect(),
        Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => Vec::new(),
    }
}

/// A User Turn's text, then its Skill receipts and User Shell Calls. Its other user-requested
/// context, such as File Reference reads, stays hidden. A User Shell Call is the standard shell
/// card, so its turn shows no separate text.
pub(super) fn project_user_blocks(
    user: &UserTurn,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> Vec<RenderBlock> {
    let mut blocks = Vec::new();
    let text = user_turn_text(user);
    let holds_shell_call = user
        .tool_items()
        .iter()
        .any(|tool| tool.kind() == ToolKind::Shell);
    if !text.is_empty() && !holds_shell_call {
        let queued = matches!(
            user.status(),
            UserTurnStatus::Pending | UserTurnStatus::Ready | UserTurnStatus::Submitting
        );
        blocks.push(RenderBlock::UserBlock(UserBlock { text, queued }));
    }
    for tool in user.tool_items() {
        match tool.kind() {
            ToolKind::Skill => blocks.push(RenderBlock::ItemCard(skill_receipt(tool))),
            ToolKind::Shell => blocks.extend(
                tool_card_block(
                    tool,
                    CardMarker::User,
                    AssistantProjectionState::default(),
                    live_shell_output,
                )
                .map(|projected| projected.block),
            ),
            _ => {}
        }
    }
    blocks
}

/// A Delegated Message as the `subagent` call the user made: `>`-marked, with its text and, once
/// it is not delivered, the reason first in the body, then the text.
pub(super) fn project_delegated_message_blocks(message: &DelegatedMessageTurn) -> Vec<RenderBlock> {
    let (action, mut body) = match message.content() {
        MessageContent::Text(text) => (
            "message",
            vec![RenderedContentBlock::Pre(pre_block(text, false))],
        ),
        // The command, never its output: that stays in the Subagent.
        MessageContent::UserShellCall(command) => (
            "shell",
            vec![RenderedContentBlock::Pre(pre_block(command, false))],
        ),
        MessageContent::Stop => ("stop", Vec::new()),
    };
    let state = match message.delivery() {
        DelegatedMessageStatus::Sending => " · sending",
        DelegatedMessageStatus::Delivered => "",
        DelegatedMessageStatus::NotDelivered { reason } => {
            body.insert(0, RenderedContentBlock::Pre(pre_block(reason, false)));
            " · not delivered"
        }
    };
    vec![RenderBlock::ItemCard(ItemCard {
        marker: CardMarker::User,
        kind: ItemKind::Unknown,
        title: "subagent".into(),
        summary: Some(format!("{action} @{}{state}", message.name())),
        badge: None,
        body,
        tail: None,
        body_in_quiet: true,
        repeat: Repeat::Single,
    })]
}

fn skill_receipt(tool: &crate::agent::types::ToolItem) -> ItemCard {
    let fields = SkillFields::from_tool(tool);
    let mut lines = Vec::new();
    if !fields.base_directory.is_empty() {
        lines.push(format!("source: {}", fields.base_directory));
    }
    if tool.status() != ToolItemStatus::Completed {
        lines.push(format!("status: {}", BadgeRender::from_tool(tool).text));
        if let Some(result) = tool.result() {
            lines.push(result.model_content());
        }
    }
    ItemCard {
        marker: CardMarker::Item,
        kind: ItemKind::Docs,
        title: format!("{SKILL_TITLE_PREFIX}{}", fields.name),
        summary: Some(fields.arguments),
        badge: Some(BadgeRender::from_tool(tool)),
        body: if lines.is_empty() {
            Vec::new()
        } else {
            vec![RenderedContentBlock::Pre(pre_block(
                &lines.join("\n"),
                false,
            ))]
        },
        tail: None,
        body_in_quiet: false,
        repeat: Repeat::Single,
    }
}

#[cfg(test)]
fn project_assistant_blocks(
    items: &imbl::Vector<std::sync::Arc<Item>>,
    thinking_tick: usize,
) -> Vec<ProjectedAssistantBlock> {
    project_assistant_blocks_with_live_shell_output(items, thinking_tick, &HashMap::new())
}

pub(super) fn project_assistant_blocks_with_live_shell_output(
    items: &imbl::Vector<std::sync::Arc<Item>>,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> Vec<ProjectedAssistantBlock> {
    let mut blocks = Vec::new();
    let mut response_buffer = String::new();
    let mut state = AssistantProjectionState::default();

    for item in items {
        match &**item {
            Item::Response(response) => {
                if response.is_empty() {
                    state.empty_response_before = true;
                } else {
                    response.append_text_to(&mut response_buffer);
                    state.empty_response_before = false;
                }
            }
            Item::Reasoning(_) | Item::Tool(_) => {
                flush_response_buffer(&mut blocks, &mut response_buffer);
                if let Some(block) =
                    project_assistant_item_block(item, state, thinking_tick, live_shell_output)
                {
                    blocks.push(block);
                }
            }
        }
    }

    flush_response_buffer(&mut blocks, &mut response_buffer);
    mark_runs(&mut blocks);
    blocks
}

fn flush_response_buffer(blocks: &mut Vec<ProjectedAssistantBlock>, response_buffer: &mut String) {
    if response_buffer.is_empty() {
        return;
    }

    let response_text = std::mem::take(response_buffer);

    blocks.push(ProjectedAssistantBlock {
        block: RenderBlock::AnswerBlock(AnswerBlock {
            blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: response_text.clone(),
            })],
        }),
        streaming: AssistantBlockStreaming::Answer { response_text },
    });
}

fn project_assistant_item_block(
    item: &Item,
    state: AssistantProjectionState,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> Option<ProjectedAssistantBlock> {
    match item {
        Item::Response(_) => None,
        Item::Reasoning(thinking) => {
            if thinking.is_empty() && thinking.status() == ReasoningItemStatus::Completed {
                return None;
            }
            let title = match thinking.status() {
                ReasoningItemStatus::Running if thinking.is_empty() => {
                    crate::ui::views::thinking_indicator::running_thinking_placeholder_title(
                        thinking_tick,
                    )
                }
                ReasoningItemStatus::Running => {
                    crate::ui::views::thinking_indicator::running_thinking_title(
                        &thinking.text(),
                        thinking_tick,
                    )
                }
                ReasoningItemStatus::Completed => {
                    crate::ui::views::thinking_indicator::completed_thinking_title(
                        &thinking.text(),
                        thinking.started_at(),
                        thinking.ended_at(),
                    )
                }
            };
            Some(ProjectedAssistantBlock {
                block: RenderBlock::ItemCard(ItemCard {
                    marker: CardMarker::Item,
                    kind: ItemKind::Thinking,
                    title,
                    summary: None,
                    badge: None,
                    body: Vec::new(),
                    tail: None,
                    body_in_quiet: false,
                    repeat: Repeat::Single,
                }),
                streaming: AssistantBlockStreaming::ItemCard {
                    stable_while_streaming: !state.empty_response_before
                        && thinking.status() == ReasoningItemStatus::Completed,
                },
            })
        }
        Item::Tool(tool) => tool_card_block(tool, CardMarker::Item, state, live_shell_output),
    }
}

fn tool_card_block(
    tool: &crate::agent::types::ToolItem,
    marker: CardMarker,
    state: AssistantProjectionState,
    live_shell_output: &HashMap<crate::agent::types::ItemId, LiveOutput>,
) -> Option<ProjectedAssistantBlock> {
    let tool_kind = tool.kind();
    if tool_kind == ToolKind::Skill {
        return Some(ProjectedAssistantBlock {
            block: RenderBlock::ItemCard(skill_receipt(tool)),
            streaming: AssistantBlockStreaming::ItemCard {
                stable_while_streaming: !state.empty_response_before
                    && matches!(
                        tool.status(),
                        ToolItemStatus::Completed | ToolItemStatus::Failed
                    ),
            },
        });
    }
    let mut kind = ItemKind::from_tool_name(&tool.name);
    let classify_diff_lines = kind == ItemKind::Edit;
    let payload = (tool_kind == ToolKind::Question)
        .then(|| QuestionPayload::from_tool(tool))
        .flatten();
    let question = payload
        .as_ref()
        .and_then(|payload| question_body(tool, payload));
    // An unanswered question is on screen in the prompt panel; its card waits for the
    // answer.
    if question.as_ref().is_some_and(Vec::is_empty) {
        return None;
    }
    let specialized_question = question.is_some();
    if specialized_question {
        kind = ItemKind::Question;
    }
    let header = match payload.as_ref().filter(|_| specialized_question) {
        Some(payload) => Some(ToolHeader::question(payload)),
        None => ToolHeader::from_tool(tool),
    };
    let mut body = Vec::new();
    if let Some(question) = question {
        body = question;
    } else if tool_kind == ToolKind::Shell {
        // A running call shows its tail instead, and a call the user made is one line once done.
        if marker == CardMarker::Item {
            body = shell_body(tool);
        }
    } else if tool_kind != ToolKind::Todo && !tool.input.is_empty() {
        body.push(RenderedContentBlock::Pre(pre_block(
            &tool.input,
            classify_diff_lines,
        )));
    }
    if !specialized_question
        && tool_kind != ToolKind::Shell
        && tool_kind != ToolKind::Todo
        && tool.status() == ToolItemStatus::Running
        && let Some(chunks) = live_shell_output.get(&tool.id())
    {
        let text = chunks
            .chunks
            .iter()
            .map(|chunk| match chunk {
                ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => text.as_str(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        body.push(RenderedContentBlock::Pre(pre_block(&text, false)));
    }
    if !specialized_question
        && tool_kind != ToolKind::Shell
        && tool_kind != ToolKind::Todo
        && let Some(output) = tool.model_output().filter(|output| !output.is_empty())
    {
        body.push(RenderedContentBlock::Pre(pre_block(
            &output,
            classify_diff_lines,
        )));
    }

    let tail = match (tool_kind, tool.status()) {
        (ToolKind::Shell, ToolItemStatus::Running) => {
            live_shell_output.get(&tool.id()).map(shell_tail)
        }
        // The model's call says why it ended in its body instead.
        (ToolKind::Shell, _) if marker == CardMarker::User => failed_shell_tail(tool),
        _ => None,
    };

    Some(ProjectedAssistantBlock {
        block: RenderBlock::ItemCard(ItemCard {
            marker,
            kind,
            title: header
                .as_ref()
                .map_or_else(|| tool_title(&tool.name, kind), |h| h.title.clone()),
            summary: if let Some(header) = header {
                header.summary
            } else {
                match tool_kind {
                    ToolKind::Todo => tool.result().map(|result| match result {
                        crate::tool::ToolResult::Completed { output } => output.text.clone(),
                        crate::tool::ToolResult::Failed { .. }
                        | crate::tool::ToolResult::Denied { .. } => result.model_content(),
                        crate::tool::ToolResult::Cancelled { .. } => {
                            "Checklist update cancelled.".into()
                        }
                        crate::tool::ToolResult::Interrupted { .. } => {
                            "Checklist update interrupted.".into()
                        }
                    }),
                    // Read the command unvalidated: a call that failed validation still shows it.
                    ToolKind::Shell => serde_json::from_str::<serde_json::Value>(&tool.input)
                        .ok()
                        .and_then(|input| input.get("command")?.as_str().map(str::to_string))
                        .or_else(|| summarize_tool_input(&tool.input)),
                    _ => summarize_tool_input(&tool.input),
                }
            },
            badge: Some(BadgeRender::from_tool(tool)),
            body,
            tail,
            // A failed shell call keeps its error line in Quiet mode.
            body_in_quiet: tool_kind == ToolKind::Shell && tool.status() == ToolItemStatus::Failed,
            repeat: Repeat::Single,
        }),
        streaming: AssistantBlockStreaming::ItemCard {
            stable_while_streaming: !state.empty_response_before
                && matches!(
                    tool.status(),
                    ToolItemStatus::Completed | ToolItemStatus::Failed
                ),
        },
    })
}

pub(super) fn question_body(
    tool: &crate::agent::types::ToolItem,
    payload: &QuestionPayload,
) -> Option<Vec<RenderedContentBlock>> {
    use crate::agent::question::{QuestionAnswer, QuestionResult};
    let QuestionPayload { request, batch } = payload;
    let result = tool.result();
    // While the prompt panel asks the questions there is no card to fill.
    if batch.is_none() && result.is_none() {
        return Some(Vec::new());
    }
    let mut lines = Vec::new();
    for question in &request.questions {
        lines.push(question.question.clone());
        if let Some(QuestionResult::Answered { answers }) = batch {
            let (answer, note) = match answers.get(&question.id)? {
                QuestionAnswer::Option { label, note, .. } => (label.as_str(), note.as_deref()),
                QuestionAnswer::None { note } => ("None of the above", note.as_deref()),
                QuestionAnswer::Skipped {} => ("Skipped", None),
            };
            lines.push(format!("Answer: {answer}"));
            if let Some(note) = note {
                lines.push(format!("Note: {note}"));
            }
        }
    }
    if matches!(batch, Some(QuestionResult::Declined {})) {
        lines.push("Questionnaire dismissed".into());
    } else if batch.is_none()
        && let Some(result) = result
    {
        lines.push(result.model_content());
    }
    Some(vec![RenderedContentBlock::Paragraph(ParagraphBlock {
        text: lines.join("\n"),
    })])
}

/// What a finished model shell call shows under its header: why it ended, when not plainly.
fn shell_body(tool: &crate::agent::types::ToolItem) -> Vec<RenderedContentBlock> {
    let mut body = Vec::new();
    if tool.status() == ToolItemStatus::Running {
        return body;
    }

    let Some(common) = tool.result() else {
        return body;
    };
    let Some(result) = ShellResult::parse(common) else {
        body.push(RenderedContentBlock::Pre(pre_block(
            &common.model_content(),
            false,
        )));
        return body;
    };
    let summary = match result {
        ShellResult::Completed {
            exit_code,
            signal,
            timed_out,
            stdout_truncated,
            stderr_truncated,
            ..
        } => {
            let mut details = Vec::new();
            if timed_out {
                details.push("timed out".to_string());
            }
            if let Some(code) = exit_code.filter(|code| *code != 0) {
                details.push(format!("exit code {code}"));
            }
            if let Some(signal) = signal {
                details.push(format!("signal {signal}"));
            }
            if stdout_truncated || stderr_truncated {
                details.push("output truncated".to_string());
            }
            (!details.is_empty()).then(|| details.join(", "))
        }
        ShellResult::Error { code, message } => Some(format!("{code}: {message}")),
        ShellResult::Interrupted { .. } => Some("interrupted".to_string()),
    };
    if let Some(text) = summary {
        body.push(RenderedContentBlock::Paragraph(ParagraphBlock { text }));
    }
    body
}

fn tool_title(name: &str, kind: ItemKind) -> String {
    match kind {
        ItemKind::Thinking => "thinking".to_string(),
        ItemKind::Question => "question".to_string(),
        ItemKind::Shell => "shell".to_string(),
        ItemKind::Search => "search".to_string(),
        ItemKind::Read => "read".to_string(),
        ItemKind::Write => "write".to_string(),
        ItemKind::Edit => "edit".to_string(),
        ItemKind::Web => "web".to_string(),
        ItemKind::Docs => "docs".to_string(),
        ItemKind::Git => "git".to_string(),
        ItemKind::Permission => "permission".to_string(),
        ItemKind::Error => "error".to_string(),
        ItemKind::Unknown => name.to_string(),
    }
}

fn pre_block(text: &str, classify_diff_lines: bool) -> PreBlock {
    let sanitized = sanitize_terminal_text(text);
    PreBlock {
        lines: sanitized
            .split('\n')
            .map(|line| RenderedPreLine {
                text: line.to_string(),
                kind: RenderedPreLineKind::from_line(line, classify_diff_lines),
            })
            .collect(),
    }
}

fn user_turn_text(user: &UserTurn) -> String {
    user.text()
}

/// The most lines of a running shell call that show.
const TAIL_LINES: usize = 3;

/// A running shell call's last lines and the count of the ones before them. The output is capped
/// at the source, which counts every line it wrote, so the count keeps climbing.
fn shell_tail(output: &LiveOutput) -> ShellTail {
    let text = joined_output(&output.chunks);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let shown = lines.len().min(TAIL_LINES);
    let total = output.total_lines.unwrap_or(0).max(lines.len());
    ShellTail {
        lines: lines[lines.len() - shown..]
            .iter()
            .map(|line| sanitize_terminal_text(line))
            .collect(),
        earlier_lines: total - shown,
        elapsed_secs: output.elapsed_secs,
    }
}

/// The last lines of a settled User Shell Call that failed, so its card says why. One that
/// succeeded or was stopped has none.
fn failed_shell_tail(tool: &crate::agent::types::ToolItem) -> Option<ShellTail> {
    let result = tool.result()?;
    let (chunks, truncated) = match ShellResult::parse(result) {
        Some(ShellResult::Completed {
            exit_code,
            stdout,
            stderr,
            stdout_truncated,
            stderr_truncated,
            ..
        }) if exit_code != Some(0) => (
            // A timeout or a signal leaves no exit code, so both count as failed.
            vec![
                ShellOutputChunk::Stdout(stdout),
                ShellOutputChunk::Stderr(stderr),
            ],
            stdout_truncated || stderr_truncated,
        ),
        None if matches!(result, crate::tool::ToolResult::Failed { .. }) => (
            vec![ShellOutputChunk::Stderr(result.model_content())],
            false,
        ),
        _ => return None,
    };
    let mut tail = shell_tail(&LiveOutput::from(chunks));
    // The stored output no longer says how many lines were cut from it.
    if truncated {
        tail.earlier_lines = 0;
    }
    Some(tail)
}

/// The chunks in the order they arrived. When the stream changes in the middle of a line, the
/// line is ended, so one stream's text never continues the other's.
fn joined_output(chunks: &[ShellOutputChunk]) -> String {
    let mut text = String::new();
    let mut previous: Option<&ShellOutputChunk> = None;
    for chunk in chunks {
        if let Some(previous) = previous
            && std::mem::discriminant(previous) != std::mem::discriminant(chunk)
            && !text.is_empty()
            && !text.ends_with('\n')
        {
            text.push('\n');
        }
        match chunk {
            ShellOutputChunk::Stdout(chunk_text) | ShellOutputChunk::Stderr(chunk_text) => {
                text.push_str(chunk_text)
            }
        }
        previous = Some(chunk);
    }
    text
}
