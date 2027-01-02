use super::block::{
    AnswerBlock, BadgeRender, CardMarker, ItemCard, ItemKind, LastQueued, LiveOutput,
    ParagraphBlock, PreBlock, ProjectedAssistantBlock, QueueHint, RenderBlock,
    RenderedContentBlock, RenderedPreLine, RenderedPreLineKind, Repeat, ShellTail, UserBlock,
    UserBlockState, Work,
};
use super::render::summarize_tool_input;
use super::runs::{SKILL_TITLE_PREFIX, mark_runs};
use super::tool_input::{QuestionPayload, SkillFields, ToolHeader};
use crate::text::sanitize_terminal_text;
use miso_core::shell::{ShellOutputChunk, ShellResult};
use miso_core::tool::FileDiff;
use miso_core::types::{
    ApprovedPlan, DelegatedMessageStatus, DelegatedMessageTurn, Excerpt, Item, ItemId,
    MessageContent, PlanDecision, ReasoningItemStatus, ToolItemStatus, ToolKind, UserTurn,
    UserTurnStatus,
};
use std::collections::HashMap;
use std::sync::Arc;

impl LastQueued {
    /// The last queued message of `session`, or none. `send_key` names the key that sends queued
    /// messages now, which only main's offers: stopping a Subagent ends its Assignment.
    pub fn of(session: &Excerpt, send_key: Option<&Arc<str>>) -> Option<Self> {
        // Queued turns follow the last one the model took.
        let waiting = || {
            session
                .turns()
                .iter()
                .rev()
                .filter_map(|turn| turn.as_user())
                .take_while(|user| user.status() != UserTurnStatus::Done)
        };
        let user = waiting().find(|user| is_queued(user) && !user_texts(user).is_empty())?;
        // The Agent sends nothing now while a message is loading or being sent.
        let blocked = || {
            waiting().any(|user| {
                matches!(
                    user.status(),
                    UserTurnStatus::Pending
                        | UserTurnStatus::Materializing
                        | UserTurnStatus::Submitting
                )
            })
        };
        let hint = match (user.status(), send_key) {
            (UserTurnStatus::Submitting, _) => QueueHint::Sending,
            (UserTurnStatus::Ready, Some(key))
                if session.delegation().is_none()
                    && session.has_active_assistant_turn()
                    && !blocked() =>
            {
                QueueHint::SendNow(Arc::clone(key))
            }
            _ => QueueHint::Queued,
        };
        Some(Self {
            turn: user.id(),
            hint,
        })
    }
}

fn is_queued(user: &UserTurn) -> bool {
    matches!(
        user.status(),
        UserTurnStatus::Pending | UserTurnStatus::Ready | UserTurnStatus::Submitting
    )
}

/// The messages a User Turn shows. A User Shell Call's card shows its turn instead.
fn user_texts(user: &UserTurn) -> Vec<String> {
    let holds_shell_call = user
        .tool_items()
        .iter()
        .any(|tool| tool.kind() == ToolKind::Shell);
    if holds_shell_call {
        return Vec::new();
    }
    user.items()
        .iter()
        // A plan's item holds the whole instruction, which its block stands for.
        .filter(|item| item.plan().is_none() && !item.text().is_empty())
        .map(|item| item.text().to_owned())
        .collect()
}

/// A User Turn's approved plan, its text, a note if it had Piped Text, then its Skill receipts and User Shell Calls.
/// Its other user-requested context, such as File Reference reads, stays hidden. A User Shell Call
/// is the standard shell card, so its turn shows no separate text. A card comes with its Item's id
/// and the note with the turn's; the text has none.
pub(super) fn project_user_blocks(
    user: &UserTurn,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
    last_queued: Option<&LastQueued>,
) -> Vec<(Option<ItemId>, RenderBlock)> {
    let mut blocks = Vec::new();
    if let Some(plan) = user.items().iter().find_map(|item| item.plan()) {
        // Named by the turn's id, apart from a later message's block.
        blocks.push((Some(user.id()), RenderBlock::PlanApproved(plan.clone())));
    }
    let texts = user_texts(user);
    if !texts.is_empty() {
        let state = if is_queued(user) {
            let hint = last_queued.filter(|last| last.is_under(user.id()));
            UserBlockState::Queued(hint.map(|last| last.hint.clone()))
        } else {
            UserBlockState::Sent
        };
        blocks.push((None, RenderBlock::UserBlock(UserBlock { texts, state })));
    }
    if user.items().iter().any(|item| item.piped().is_some()) {
        // Named by the turn's id: a second block without one would share the text's scroll anchor.
        blocks.push((Some(user.id()), RenderBlock::ItemCard(piped_text_note())));
    }
    for tool in user.tool_items() {
        let card = match tool.kind() {
            ToolKind::Skill => Some(RenderBlock::ItemCard(skill_receipt(tool))),
            ToolKind::Shell => tool_card_block(tool, CardMarker::User, live_shell_output)
                .map(|projected| projected.block),
            _ => None,
        };
        blocks.extend(card.map(|block| (Some(tool.id()), block)));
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
    let card = ItemCard {
        marker: CardMarker::User,
        kind: ItemKind::Unknown,
        title: "subagent".into(),
        summary: Some(format!("{action} @{}{state}", message.name())),
        badge: None,
        body,
        tail: None,
        body_in_normal: true,
        repeat: Repeat::Single,
    };
    vec![RenderBlock::ItemCard(card)]
}

/// Says that a prompt had Piped Text, never what it holds.
fn piped_text_note() -> ItemCard {
    ItemCard {
        marker: CardMarker::Item,
        kind: ItemKind::Unknown,
        title: "Piped text".into(),
        summary: None,
        badge: None,
        body: Vec::new(),
        tail: None,
        body_in_normal: false,
        repeat: Repeat::Single,
    }
}

fn skill_receipt(tool: &miso_core::types::ToolItem) -> ItemCard {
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
        body_in_normal: false,
        repeat: Repeat::Single,
    }
}

pub(super) fn project_assistant_blocks_with_live_shell_output(
    items: &imbl::Vector<std::sync::Arc<Item>>,
    thinking_tick: usize,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
) -> Vec<ProjectedAssistantBlock> {
    project_assistant_blocks(
        items,
        thinking_tick,
        live_shell_output,
        str::to_owned,
        false,
    )
}

/// As above, with `thought` making the text a Thought's title shows out of what the model wrote.
pub(super) fn project_assistant_blocks(
    items: &imbl::Vector<std::sync::Arc<Item>>,
    thinking_tick: usize,
    live_shell_output: &HashMap<ItemId, LiveOutput>,
    thought: fn(&str) -> String,
    quiet: bool,
) -> Vec<ProjectedAssistantBlock> {
    let mut blocks = Vec::new();
    let mut response_start = None;
    let mut response_buffer = String::new();

    for item in items {
        if let Item::Response(response) = &**item {
            if !response.is_empty() {
                response_start.get_or_insert(response.id());
                response.append_text_to(&mut response_buffer);
            }
            continue;
        }
        flush_response(&mut blocks, &mut response_start, &mut response_buffer);
        blocks.extend(project_assistant_item_block(
            item,
            thinking_tick,
            live_shell_output,
            thought,
            quiet,
        ));
    }

    flush_response(&mut blocks, &mut response_start, &mut response_buffer);
    if !quiet {
        mark_runs(&mut blocks);
    }
    blocks
}

/// Ends the Answer block being gathered, if any: `start` is its first Item.
fn flush_response(
    blocks: &mut Vec<ProjectedAssistantBlock>,
    start: &mut Option<ItemId>,
    response_buffer: &mut String,
) {
    let Some(item) = start.take() else {
        return;
    };
    let response_text = std::mem::take(response_buffer);

    blocks.push(ProjectedAssistantBlock {
        item,
        work: None,
        block: RenderBlock::AnswerBlock(AnswerBlock {
            blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: response_text.clone(),
            })],
        }),
        answer: Some(response_text),
    });
}

fn project_assistant_item_block(
    item: &Item,
    thinking_tick: usize,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
    thought: fn(&str) -> String,
    quiet: bool,
) -> Option<ProjectedAssistantBlock> {
    match item {
        Item::External(activity) => Some(ProjectedAssistantBlock {
            item: activity.id(),
            work: None,
            block: RenderBlock::ItemCard(ItemCard {
                marker: CardMarker::Item,
                kind: ItemKind::Unknown,
                title: format!("ACP · {}", sanitize_terminal_text(activity.title())),
                summary: Some(
                    match activity.status() {
                        miso_core::types::ExternalStatus::Pending => "pending",
                        miso_core::types::ExternalStatus::InProgress => "running",
                        miso_core::types::ExternalStatus::Completed => "completed",
                        miso_core::types::ExternalStatus::Failed => "failed",
                        miso_core::types::ExternalStatus::Interrupted => "interrupted",
                    }
                    .into(),
                ),
                badge: None,
                body: if activity.output().is_empty() {
                    Vec::new()
                } else {
                    vec![RenderedContentBlock::Pre(pre_block(
                        activity.output(),
                        false,
                    ))]
                },
                tail: None,
                body_in_normal: false,
                repeat: Repeat::Single,
            }),
            answer: None,
        }),
        Item::Response(_) => None,
        Item::Reasoning(thinking) => {
            // What shows decides emptiness: a Thought may be nothing but a comment.
            let text = thought(&thinking.text());
            if !quiet && text.is_empty() && thinking.status() == ReasoningItemStatus::Completed {
                return None;
            }
            // Quiet draws the label, pulse and elapsed time once on the section header.
            let title = match thinking.status() {
                _ if quiet => text,
                ReasoningItemStatus::Running if text.is_empty() => {
                    crate::thinking_indicator::running_thinking_placeholder_title(thinking_tick)
                }
                ReasoningItemStatus::Running => {
                    crate::thinking_indicator::running_thinking_title(&text, thinking_tick)
                }
                ReasoningItemStatus::Completed => {
                    crate::thinking_indicator::completed_thinking_title(
                        &text,
                        thinking.started_at(),
                        thinking.ended_at(),
                    )
                }
            };
            Some(ProjectedAssistantBlock {
                item: thinking.id(),
                work: Some(match thinking.status() {
                    ReasoningItemStatus::Running => Work::Thinking {
                        since: thinking.started_at(),
                    },
                    ReasoningItemStatus::Completed => Work::Thought {
                        elapsed: thinking
                            .started_at()
                            .zip(thinking.ended_at())
                            .and_then(|(start, end)| end.duration_since(start).ok()),
                    },
                }),
                block: RenderBlock::ItemCard(ItemCard {
                    marker: CardMarker::Item,
                    kind: ItemKind::Thinking,
                    title,
                    summary: None,
                    badge: None,
                    body: Vec::new(),
                    tail: None,
                    body_in_normal: false,
                    repeat: Repeat::Single,
                }),
                answer: None,
            })
        }
        Item::Tool(tool) => tool_card_block(tool, CardMarker::Item, live_shell_output),
    }
}

fn tool_card_block(
    tool: &miso_core::types::ToolItem,
    marker: CardMarker,
    live_shell_output: &HashMap<miso_core::types::ItemId, LiveOutput>,
) -> Option<ProjectedAssistantBlock> {
    let tool_kind = tool.kind();
    // A plan call's input holds the draft, and so may its completed result.
    let plan = tool_kind == ToolKind::Other && tool.name == "plan";
    // An approval is the plan, not a tool call: it stays out of Work Groups and their counts.
    if plan
        && tool.status() == ToolItemStatus::Completed
        && let Some(approved) = tool
            .result()
            .and_then(|result| ApprovedPlan::from_output(result.output()?))
    {
        return Some(ProjectedAssistantBlock {
            item: tool.id(),
            work: None,
            block: RenderBlock::PlanApproved(approved),
            answer: None,
        });
    }
    if tool_kind == ToolKind::Skill {
        return Some(ProjectedAssistantBlock {
            item: tool.id(),
            work: Some(Work::Call(tool.status())),
            block: RenderBlock::ItemCard(skill_receipt(tool)),
            answer: None,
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
    let file_diff = matches!(tool_kind, ToolKind::Edit | ToolKind::Write)
        .then(|| file_diff_body(tool))
        .flatten();
    let has_file_diff = file_diff.is_some();
    // The header names the path and the output's line numbers show the range.
    let completed_read = tool_kind == ToolKind::Read && tool.status() == ToolItemStatus::Completed;
    let mut body = Vec::new();
    if let Some(shown) = question.or(file_diff) {
        body = shown;
    } else if tool_kind == ToolKind::Shell {
        // A running call shows its tail instead, and a call the user made is one line once done.
        if marker == CardMarker::Item {
            body = shell_body(tool);
        }
    } else if tool_kind != ToolKind::Todo && !completed_read && !plan && !tool.input().is_empty() {
        body.push(RenderedContentBlock::Pre(pre_block(
            tool.input(),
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
        && !has_file_diff
        && tool_kind != ToolKind::Shell
        && tool_kind != ToolKind::Todo
        && let Some(output) = tool.model_output().filter(|output| !output.is_empty())
        // Of a completed plan call's results, only a Revise's note is news.
        && (!plan
            || tool.status() != ToolItemStatus::Completed
            || PlanDecision::is_revision_result(&output))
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
        item: tool.id(),
        work: (!(specialized_question && tool.status() == ToolItemStatus::Completed))
            .then(|| Work::Call(tool.status())),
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
                        miso_core::tool::ToolResult::Completed { output } => output.text.clone(),
                        miso_core::tool::ToolResult::Failed { .. }
                        | miso_core::tool::ToolResult::Denied { .. } => result.model_content(),
                        miso_core::tool::ToolResult::Cancelled { .. } => {
                            "Checklist update cancelled.".into()
                        }
                        miso_core::tool::ToolResult::Interrupted { .. }
                        | miso_core::tool::ToolResult::InterruptedByRestart => {
                            "Checklist update interrupted.".into()
                        }
                    }),
                    // Read the command unvalidated: a call that failed validation still shows it.
                    ToolKind::Shell => serde_json::from_str::<serde_json::Value>(tool.input())
                        .ok()
                        .and_then(|input| input.get("command")?.as_str().map(str::to_string))
                        .or_else(|| summarize_tool_input(tool.input())),
                    _ => summarize_tool_input(tool.input()),
                }
            },
            badge: Some(BadgeRender::from_tool(tool)),
            body,
            tail,
            // A failed shell or plan call keeps its error line in Normal mode.
            body_in_normal: (tool_kind == ToolKind::Shell || plan)
                && tool.status() == ToolItemStatus::Failed,
            repeat: Repeat::Single,
        }),
        answer: None,
    })
}

pub(super) fn question_body(
    tool: &miso_core::types::ToolItem,
    payload: &QuestionPayload,
) -> Option<Vec<RenderedContentBlock>> {
    use miso_core::question::{QuestionAnswer, QuestionResult};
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

/// A finished file change: its result text, then what changed. `None` without a stored diff.
fn file_diff_body(tool: &miso_core::types::ToolItem) -> Option<Vec<RenderedContentBlock>> {
    let FileDiff { diff } = FileDiff::from_output(tool.result()?.output()?)?;
    let text = tool.model_output().unwrap_or_default();
    let mut body = vec![RenderedContentBlock::Pre(pre_block(&text, false))];
    if !diff.is_empty() {
        body.push(RenderedContentBlock::Diff(pre_block(&diff, true)));
    }
    Some(body)
}

/// What a finished model shell call shows under its header: why it ended, when not plainly.
fn shell_body(tool: &miso_core::types::ToolItem) -> Vec<RenderedContentBlock> {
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
fn failed_shell_tail(tool: &miso_core::types::ToolItem) -> Option<ShellTail> {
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
        None if matches!(result, miso_core::tool::ToolResult::Failed { .. }) => (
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
