#[cfg(test)]
use super::block::RenderedBlocks;
use super::block::{
    AnswerBlock, AssistantBlockStreaming, BadgeRender, ItemCard, ItemKind, ParagraphBlock,
    PreBlock, ProjectedAssistantBlock, RenderBlock, RenderedContentBlock, RenderedPreLine,
    RenderedPreLineKind, UserBlock,
};
use super::render::summarize_tool_input;
use crate::agent::shell::{ShellOutputChunk, ShellResult, parse_shell_input};
use crate::agent::types::{Item, ReasoningItemStatus, ToolItemStatus, ToolKind, UserTurn};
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
        Turn::User(user) => project_user_blocks(user),
        Turn::Assistant(assistant) => project_assistant_blocks(assistant.items(), thinking_tick)
            .into_iter()
            .map(|projected| projected.block)
            .collect(),
        Turn::DelegatedResult(_) | Turn::Summary(_) => Vec::new(),
    }
}

pub(super) fn project_user_blocks(user: &UserTurn) -> Vec<RenderBlock> {
    let mut blocks = Vec::new();
    let text = user_turn_text(user);
    if !text.is_empty() {
        blocks.push(RenderBlock::UserBlock(UserBlock { text }));
    }
    blocks.extend(
        user.tool_items()
            .iter()
            .filter(|tool| tool.kind() == ToolKind::Skill)
            .map(|tool| RenderBlock::ItemCard(skill_receipt(tool))),
    );
    blocks
}

/// A skill call's identifying fields, read preferentially from its output
/// payload (present once the load completes) and falling back to its input
/// arguments (present from the moment the call is made). Parsed once here
/// instead of probing `tool.input`/the output `Value` ad hoc at each field
/// lookup.
struct SkillFields {
    base_directory: String,
    name: String,
    arguments: String,
}

impl SkillFields {
    fn from_tool(tool: &crate::agent::types::ToolItem) -> Self {
        let input: serde_json::Value = serde_json::from_str(&tool.input).unwrap_or_default();
        let data = tool
            .result()
            .and_then(|r| r.output())
            .and_then(|o| o.data.as_deref());
        let field = |key| {
            data.and_then(|v| v.get(key))
                .or_else(|| input.get(key))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        Self {
            base_directory: field("base_directory"),
            name: field("name"),
            arguments: field("arguments"),
        }
    }
}

fn skill_receipt(tool: &crate::agent::types::ToolItem) -> ItemCard {
    let fields = SkillFields::from_tool(tool);
    let mut lines = Vec::new();
    if !fields.base_directory.is_empty() {
        lines.push(format!("source: {}", fields.base_directory));
    }
    if tool.status() != ToolItemStatus::Completed {
        lines.push(format!(
            "status: {}",
            BadgeRender::from_status(tool.status()).text
        ));
        if let Some(result) = tool.result() {
            lines.push(result.model_content());
        }
    }
    ItemCard {
        kind: ItemKind::Docs,
        title: format!("Skill {}", fields.name),
        summary: Some(fields.arguments),
        badge: Some(BadgeRender::from_status(tool.status())),
        body: if lines.is_empty() {
            Vec::new()
        } else {
            vec![RenderedContentBlock::Pre(pre_block(
                &lines.join("\n"),
                false,
            ))]
        },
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
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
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
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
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
                    kind: ItemKind::Thinking,
                    title,
                    summary: None,
                    badge: None,
                    body: Vec::new(),
                }),
                streaming: AssistantBlockStreaming::ItemCard {
                    stable_while_streaming: !state.empty_response_before
                        && thinking.status() == ReasoningItemStatus::Completed,
                },
            })
        }
        Item::Tool(tool) => {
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
            let question = (tool_kind == ToolKind::Question)
                .then(|| question_body(tool))
                .flatten();
            // An unanswered question is on screen in the prompt panel; its card waits for the
            // answer.
            if question.as_ref().is_some_and(Vec::is_empty) {
                return None;
            }
            let specialized_question = question.is_some();
            if specialized_question {
                kind = ItemKind::Question;
            }
            let mut body = Vec::new();
            if let Some(question) = question {
                body = question;
            } else if tool_kind == ToolKind::Shell {
                body = shell_body(tool, live_shell_output.get(&tool.id()));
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
                    .iter()
                    .map(|chunk| match chunk {
                        ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => {
                            text.as_str()
                        }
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

            Some(ProjectedAssistantBlock {
                block: RenderBlock::ItemCard(ItemCard {
                    kind,
                    title: tool_title(&tool.name, kind),
                    summary: if specialized_question {
                        None
                    } else {
                        match tool_kind {
                            ToolKind::Todo => tool.result().map(|result| match result {
                                crate::tool::ToolResult::Completed { output } => {
                                    output.text.clone()
                                }
                                crate::tool::ToolResult::Failed { .. }
                                | crate::tool::ToolResult::Denied { .. } => result.model_content(),
                                crate::tool::ToolResult::Cancelled { .. } => {
                                    "Checklist update cancelled.".into()
                                }
                                crate::tool::ToolResult::Interrupted { .. } => {
                                    "Checklist update interrupted.".into()
                                }
                            }),
                            ToolKind::Shell => parse_shell_input(&tool.input)
                                .ok()
                                .map(|input| input.command),
                            _ => summarize_tool_input(&tool.input),
                        }
                    },
                    badge: Some(BadgeRender::from_status(tool.status())),
                    body,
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
    }
}

/// A question tool call's request and (once answered) result, parsed once
/// from `tool.input`/the output payload instead of at each field the
/// renderer needs.
struct QuestionPayload {
    request: crate::agent::question::QuestionRequest,
    batch: Option<crate::agent::question::QuestionResult>,
}

impl QuestionPayload {
    fn from_tool(tool: &crate::agent::types::ToolItem) -> Option<Self> {
        use crate::agent::question::{QuestionRequest, QuestionResult};
        let request: QuestionRequest = serde_json::from_str(&tool.input).ok()?;
        request.validate_structure().ok()?;
        let result = tool.result();
        let batch = if tool.status() == ToolItemStatus::Completed {
            let data = result?.output()?.data.as_deref()?;
            Some(serde_json::from_value::<QuestionResult>(data.clone()).ok()?)
        } else {
            None
        };
        Some(Self { request, batch })
    }
}

pub(super) fn question_body(
    tool: &crate::agent::types::ToolItem,
) -> Option<Vec<RenderedContentBlock>> {
    use crate::agent::question::{QuestionAnswer, QuestionResult};
    let QuestionPayload { request, batch } = QuestionPayload::from_tool(tool)?;
    let result = tool.result();
    // While the prompt panel asks the questions there is no card to fill.
    if batch.is_none() && result.is_none() {
        return Some(Vec::new());
    }
    let mut lines = Vec::new();
    for question in &request.questions {
        lines.push(question.question.clone());
        if let Some(QuestionResult::Answered { answers }) = &batch {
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

/// The shell tool's structured result, parsed once from its output payload
/// instead of inline at the point where the summary line is built.
fn parsed_shell_result(result: &crate::tool::ToolResult) -> Option<ShellResult> {
    result
        .output()
        .and_then(|output| output.data.as_ref())
        .and_then(|data| serde_json::from_value::<ShellResult>((**data).clone()).ok())
}

fn shell_body(
    tool: &crate::agent::types::ToolItem,
    live_output: Option<&Vec<ShellOutputChunk>>,
) -> Vec<RenderedContentBlock> {
    let mut body =
        live_output
            .filter(|output| !output.is_empty())
            .map_or_else(Vec::new, |output| {
                let text = output
                    .iter()
                    .map(|chunk| match chunk {
                        ShellOutputChunk::Stdout(text) => format!("stdout: {text}\n"),
                        ShellOutputChunk::Stderr(text) => format!("stderr: {text}\n"),
                    })
                    .collect::<String>();
                vec![RenderedContentBlock::Pre(pre_block(&text, false))]
            });
    if tool.status() == ToolItemStatus::Running {
        return body;
    }

    let Some(common) = tool.result() else {
        return body;
    };
    let Some(result) = parsed_shell_result(common) else {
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
