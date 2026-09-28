use crate::agent::shell::{ShellOutputChunk, ShellResult, parse_shell_input};
use crate::agent::types::{
    Item, ReasoningItemStatus, Session, ToolItemStatus, ToolKind, Turn, TurnStatus, UserTurn,
};
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::theme::UiTheme;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::collections::HashMap;
use unicode_width::UnicodeWidthChar;

const SESSION_WRAP_RIGHT_MARGIN: usize = 1;

pub(crate) type RenderedLine = Line<'static>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RenderedSession {
    pub(crate) lines: Vec<RenderedLine>,
    pub(crate) stable_line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LineCommitPlan {
    pub(crate) newly_committed: Vec<Line<'static>>,
    pub(crate) next_committed_line_count: usize,
    pub(crate) visible_tail: Vec<Line<'static>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RenderedBlocks {
    pub(crate) blocks: Vec<RenderBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RenderBlock {
    UserBlock(UserBlock),
    ItemCard(ItemCard),
    AnswerBlock(AnswerBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserBlock {
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemCard {
    pub(crate) kind: ItemKind,
    pub(crate) title: String,
    pub(crate) summary: Option<String>,
    pub(crate) badge: Option<BadgeRender>,
    pub(crate) body: Vec<RenderedContentBlock>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnswerBlock {
    pub(crate) blocks: Vec<RenderedContentBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ItemKind {
    Thinking,
    Question,
    Shell,
    Search,
    Read,
    Write,
    Edit,
    Web,
    Docs,
    Git,
    Permission,
    Error,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BadgeTone {
    Ok,
    Warn,
    Bad,
    Info,
    #[cfg(test)]
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BadgeRender {
    pub(crate) text: String,
    pub(crate) tone: BadgeTone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RenderedContentBlock {
    Paragraph(ParagraphBlock),
    Pre(PreBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParagraphBlock {
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreBlock {
    pub(crate) lines: Vec<RenderedPreLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RenderedPreLineKind {
    Add,
    Delete,
    #[default]
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderedPreLine {
    pub(crate) text: String,
    pub(crate) kind: RenderedPreLineKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectedAssistantBlock {
    block: RenderBlock,
    streaming: AssistantBlockStreaming,
}

/// How a projected assistant block behaves while its turn is still
/// streaming. `Answer` (streamed model prose) carries its own text alongside
/// the rendered block so the stable-prefix logic can measure completed lines
/// directly, and is never judged by `stable_while_streaming` — only one of
/// the two ever applied, so folding them into one field per variant removes
/// the possibility of setting both (or neither).
#[derive(Debug, Clone, PartialEq, Eq)]
enum AssistantBlockStreaming {
    Answer { response_text: String },
    ItemCard { stable_while_streaming: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct AssistantProjectionState {
    empty_response_before: bool,
}

impl ItemKind {
    fn from_tool_name(name: &str) -> Self {
        let normalized = name.trim().to_ascii_lowercase();

        if normalized == "bash"
            || normalized == "shell"
            || normalized.starts_with("bash_")
            || normalized.starts_with("shell_")
        {
            Self::Shell
        } else if normalized.starts_with("search") || normalized.starts_with("grep") {
            Self::Search
        } else if normalized.starts_with("read") || normalized.starts_with("view") {
            Self::Read
        } else if normalized.starts_with("write") {
            Self::Write
        } else if normalized.starts_with("edit") || normalized.starts_with("apply_patch") {
            Self::Edit
        } else if normalized.starts_with("web") || normalized.starts_with("fetch") {
            Self::Web
        } else if normalized.starts_with("docs") || normalized.starts_with("context7") {
            Self::Docs
        } else if normalized.starts_with("git") {
            Self::Git
        } else if normalized.starts_with("permission") || normalized.starts_with("approve") {
            Self::Permission
        } else if normalized.starts_with("error") {
            Self::Error
        } else {
            Self::Unknown
        }
    }
}

impl BadgeRender {
    fn new(text: impl Into<String>, tone: BadgeTone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }

    fn from_status(status: ToolItemStatus) -> Self {
        match status {
            ToolItemStatus::Pending => Self::new("pending", BadgeTone::Warn),
            ToolItemStatus::AwaitingApproval => Self::new("awaiting approval", BadgeTone::Warn),
            ToolItemStatus::Approved => Self::new("approved", BadgeTone::Info),
            ToolItemStatus::Running => Self::new("running", BadgeTone::Info),
            ToolItemStatus::Completed => Self::new("completed", BadgeTone::Ok),
            ToolItemStatus::Failed => Self::new("failed", BadgeTone::Bad),
            ToolItemStatus::Cancelled => Self::new("cancelled", BadgeTone::Warn),
            ToolItemStatus::Denied => Self::new("denied", BadgeTone::Warn),
            ToolItemStatus::Interrupted => Self::new("interrupted", BadgeTone::Warn),
        }
    }
}

#[cfg(test)]
pub(crate) fn project_session_blocks(session: &Session) -> RenderedBlocks {
    let mut blocks = Vec::new();

    for turn in &session.turns {
        blocks.extend(project_turn_blocks(turn, 0));
    }

    RenderedBlocks { blocks }
}

#[cfg(test)]
fn project_turn_blocks(turn: &Turn, thinking_tick: usize) -> Vec<RenderBlock> {
    match turn {
        Turn::User(user) => project_user_blocks(user),
        Turn::Assistant(assistant) => project_assistant_blocks(&assistant.items, thinking_tick)
            .into_iter()
            .map(|projected| projected.block)
            .collect(),
        Turn::DelegatedResult(_) | Turn::Summary(_) => Vec::new(),
    }
}

fn project_user_blocks(user: &UserTurn) -> Vec<RenderBlock> {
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
            .and_then(|r| r.output.as_ref())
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
    if tool.status != ToolItemStatus::Completed {
        lines.push(format!(
            "status: {}",
            BadgeRender::from_status(tool.status).text
        ));
        if let Some(result) = tool.result() {
            lines.push(result.model_content());
        }
    }
    ItemCard {
        kind: ItemKind::Docs,
        title: format!("Skill {}", fields.name),
        summary: Some(fields.arguments),
        badge: Some(BadgeRender::from_status(tool.status)),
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
fn project_assistant_blocks(items: &[Item], thinking_tick: usize) -> Vec<ProjectedAssistantBlock> {
    project_assistant_blocks_with_live_shell_output(items, thinking_tick, &HashMap::new())
}

fn project_assistant_blocks_with_live_shell_output(
    items: &[Item],
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
) -> Vec<ProjectedAssistantBlock> {
    let mut blocks = Vec::new();
    let mut response_buffer = String::new();
    let mut state = AssistantProjectionState::default();

    for item in items {
        match item {
            Item::Response(response) => {
                if response.text.is_empty() {
                    state.empty_response_before = true;
                } else {
                    response_buffer.push_str(&response.text);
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
            if thinking.text().is_empty() && thinking.status == ReasoningItemStatus::Completed {
                return None;
            }
            let title = match thinking.status {
                ReasoningItemStatus::Running if thinking.text().is_empty() => {
                    crate::ui::realm::thinking_indicator::running_thinking_placeholder_title(
                        thinking_tick,
                    )
                }
                ReasoningItemStatus::Running => {
                    crate::ui::realm::thinking_indicator::running_thinking_title(
                        thinking.text(),
                        thinking_tick,
                    )
                }
                ReasoningItemStatus::Completed => {
                    crate::ui::realm::thinking_indicator::completed_thinking_title(
                        thinking.text(),
                        thinking.started_at,
                        thinking.ended_at,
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
                        && thinking.status == ReasoningItemStatus::Completed,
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
                                tool.status,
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
                && tool.status == ToolItemStatus::Running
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
                            ToolKind::Todo => tool.result().map(|result| match result.status {
                                crate::tool::ToolStatus::Completed => result
                                    .output
                                    .as_ref()
                                    .map(|output| output.text.clone())
                                    .unwrap_or_default(),
                                crate::tool::ToolStatus::Failed
                                | crate::tool::ToolStatus::Denied => result.model_content(),
                                crate::tool::ToolStatus::Cancelled => {
                                    "Checklist update cancelled.".into()
                                }
                                crate::tool::ToolStatus::Interrupted => {
                                    "Checklist update interrupted.".into()
                                }
                            }),
                            ToolKind::Shell => parse_shell_input(&tool.input)
                                .ok()
                                .map(|input| input.command),
                            _ => summarize_tool_input(&tool.input),
                        }
                    },
                    badge: Some(BadgeRender::from_status(tool.status)),
                    body,
                }),
                streaming: AssistantBlockStreaming::ItemCard {
                    stable_while_streaming: !state.empty_response_before
                        && matches!(
                            tool.status,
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
        let batch = if tool.status == ToolItemStatus::Completed {
            let data = result?.output.as_ref()?.data.as_deref()?;
            Some(serde_json::from_value::<QuestionResult>(data.clone()).ok()?)
        } else {
            None
        };
        Some(Self { request, batch })
    }
}

fn question_body(tool: &crate::agent::types::ToolItem) -> Option<Vec<RenderedContentBlock>> {
    use crate::agent::question::{QuestionAnswer, QuestionResult};
    let QuestionPayload { request, batch } = QuestionPayload::from_tool(tool)?;
    let result = tool.result();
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
    Some(vec![RenderedContentBlock::Pre(pre_block(
        &lines.join("\n"),
        false,
    ))])
}

/// The shell tool's structured result, parsed once from its output payload
/// instead of inline at the point where the summary line is built.
fn parsed_shell_result(result: &crate::tool::ToolResult) -> Option<ShellResult> {
    result
        .output
        .as_ref()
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
    if tool.status == ToolItemStatus::Running {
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
        ShellResult::Denied { message } => Some(format!("denied: {message}")),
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

fn summarize_tool_input(text: &str) -> Option<String> {
    let sanitized = sanitize_terminal_text(text);
    let first_line = sanitized
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())?;

    Some(truncate_to_display_width(first_line, 80))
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

pub(crate) fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }

    let mut result = String::new();
    let mut used_width = 0;
    for ch in text.chars() {
        let ch_width = char_display_width(ch);
        if used_width + ch_width > max_width {
            break;
        }
        result.push(ch);
        used_width += ch_width;
    }
    result
}

impl RenderedPreLineKind {
    fn from_line(line: &str, classify_diff_lines: bool) -> Self {
        if !classify_diff_lines {
            Self::Context
        } else if line.starts_with('+') {
            Self::Add
        } else if line.starts_with('-') {
            Self::Delete
        } else {
            Self::Context
        }
    }
}

pub(crate) fn render_blocks_to_lines(
    blocks: &RenderedBlocks,
    theme: &UiTheme,
    width: u16,
) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &blocks.blocks {
        match block {
            RenderBlock::UserBlock(user) => lines.extend(render_user_block(user, theme, width)),
            RenderBlock::ItemCard(card) => lines.extend(render_item_card(card, theme, width)),
            RenderBlock::AnswerBlock(answer) => {
                lines.extend(render_answer_block(answer, theme, width))
            }
        }
    }

    lines
}

fn render_user_block(user: &UserBlock, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let width = usize::from(width);
    let indent = "> ";
    let indent_width = display_width(indent);
    let content_width = content_width(width, indent_width);
    let mut lines = Vec::new();

    for logical_line in split_and_wrap_lines(&user.text, content_width) {
        let padding = if width == 0 {
            String::new()
        } else {
            let visible_width = indent_width + display_width(&logical_line);
            " ".repeat(width.saturating_sub(visible_width))
        };
        lines.push(
            Line::from(Span::styled(
                format!("{indent}{logical_line}{padding}"),
                theme.user_block_text,
            ))
            .style(theme.user_block),
        );
    }

    lines
}

fn render_item_card(card: &ItemCard, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    if card.kind == ItemKind::Thinking {
        return render_thinking_card(card, theme, width);
    }

    let mut lines = Vec::new();
    let summary = card
        .summary
        .as_deref()
        .and_then(summarize_tool_input)
        .unwrap_or_default();
    let marker_style = card
        .badge
        .as_ref()
        .map(|badge| badge_style(badge.tone, theme))
        .unwrap_or(theme.item_card_prefix);
    let mut header = vec![Span::styled("⏺", marker_style), Span::raw(" ")];
    header.push(Span::styled(
        sanitize_terminal_text(&card.title),
        item_kind_style(card.kind, theme),
    ));
    if !summary.is_empty() {
        header.push(Span::styled("(", theme.item_card_body));
        header.push(Span::styled(summary, theme.item_card_body));
        header.push(Span::styled(")", theme.item_card_body));
    }

    let mut header_line = Line::from(header);
    pad_line_to_width(&mut header_line, width, Style::default());
    lines.push(header_line);

    let (mut body_lines, hidden_line_count) = render_item_card_body(card, theme, width);

    if hidden_line_count > 0 {
        body_lines.push(Line::from(Span::styled(
            format!("    ... {hidden_line_count} lines hidden"),
            theme.muted,
        )));
    }

    for line in &mut body_lines {
        pad_line_to_width(line, width, Style::default());
    }

    lines.extend(body_lines);

    lines
}

fn render_thinking_card(card: &ItemCard, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let content_width = content_width(usize::from(width), 0);
    let mut lines = Vec::new();

    for wrapped in split_and_wrap_lines(&card.title, content_width) {
        let mut line = Line::from(Span::styled(wrapped, theme.thinking_accent));
        pad_line_to_width(&mut line, width, theme.thinking_accent);
        lines.push(line);
    }

    lines
}

fn render_answer_block(answer: &AnswerBlock, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &answer.blocks {
        lines.extend(render_content_block(block, theme, width, "⏺ ", "  "));
    }

    for line in &mut lines {
        if line.spans.len() > 1 {
            for span in line.spans.iter_mut().skip(1) {
                if span.style == Style::default() {
                    span.style = theme.answer_text;
                }
            }
        }
        pad_line_to_width(line, width, Style::default());
    }

    lines
}

fn blank_lines(count: usize, style: Style, width: u16) -> Vec<RenderedLine> {
    (0..count)
        .map(|_| blank_line(style, width))
        .collect::<Vec<_>>()
}

fn blank_line(style: Style, width: u16) -> RenderedLine {
    if style.bg.is_some() && width > 0 {
        Line::from(Span::styled(
            " ".repeat(usize::from(width)),
            Style::default().bg(style.bg.unwrap_or_default()),
        ))
        .style(style)
    } else {
        Line::default().style(style)
    }
}

fn render_item_card_body(
    card: &ItemCard,
    theme: &UiTheme,
    width: u16,
) -> (Vec<RenderedLine>, usize) {
    let mut lines = Vec::new();
    let mut remaining_logical_lines = matches!(
        card.body.first(),
        Some(RenderedContentBlock::Pre(PreBlock { lines }))
            if lines.first().is_some_and(|line| line.text.starts_with("stdout: ") || line.text.starts_with("stderr: "))
    )
    .then_some(10)
    .unwrap_or(5);
    if card.kind == ItemKind::Question {
        remaining_logical_lines = usize::MAX;
    }
    let mut hidden_logical_lines = 0;

    for block in &card.body {
        let (mut block_lines, used_logical_lines, total_logical_lines) =
            render_content_block_limited(
                block,
                theme,
                width,
                if lines.is_empty() { "  - " } else { "    " },
                "    ",
                remaining_logical_lines,
            );
        lines.append(&mut block_lines);
        remaining_logical_lines = remaining_logical_lines.saturating_sub(used_logical_lines);
        hidden_logical_lines += total_logical_lines.saturating_sub(used_logical_lines);
    }

    (lines, hidden_logical_lines)
}

fn prepend_blank_lines(
    mut lines: Vec<RenderedLine>,
    count: usize,
    style: Style,
    width: u16,
) -> Vec<RenderedLine> {
    if count == 0 {
        return lines;
    }

    let mut prefixed = blank_lines(count, style, width);
    prefixed.append(&mut lines);
    prefixed
}

fn pad_line_to_width(line: &mut RenderedLine, width: u16, fill_style: Style) {
    if width == 0 {
        return;
    }

    let visible_width = line_display_width(line);
    let width = usize::from(width);
    if visible_width >= width {
        return;
    }

    line.spans
        .push(Span::styled(" ".repeat(width - visible_width), fill_style));
}

fn render_content_block(
    block: &RenderedContentBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
) -> Vec<RenderedLine> {
    match block {
        RenderedContentBlock::Paragraph(paragraph) => render_hanging_text_block(
            &sanitize_terminal_text(&paragraph.text),
            theme.item_card_body,
            width,
            first_prefix,
            continuation_prefix,
        ),
        RenderedContentBlock::Pre(pre) => {
            render_hanging_pre_block(
                pre,
                theme,
                width,
                first_prefix,
                continuation_prefix,
                pre.lines.len(),
            )
            .0
        }
    }
}

fn render_content_block_limited(
    block: &RenderedContentBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
    remaining_logical_lines: usize,
) -> (Vec<RenderedLine>, usize, usize) {
    match block {
        RenderedContentBlock::Paragraph(paragraph) => {
            let sanitized = sanitize_terminal_text(&paragraph.text);
            let logical_lines: Vec<&str> = sanitized.split('\n').collect();
            let total_logical_lines = logical_lines.len();
            let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
            let limited_text = logical_lines
                .iter()
                .take(used_logical_lines)
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            let lines = render_hanging_text_block(
                &limited_text,
                theme.item_card_body,
                width,
                first_prefix,
                continuation_prefix,
            );

            (lines, used_logical_lines, total_logical_lines)
        }
        RenderedContentBlock::Pre(pre) => render_hanging_pre_block(
            pre,
            theme,
            width,
            first_prefix,
            continuation_prefix,
            remaining_logical_lines,
        ),
    }
}

fn render_hanging_text_block(
    text: &str,
    style: Style,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
) -> Vec<RenderedLine> {
    let available_width = content_width(usize::from(width), display_width(first_prefix));
    let mut lines = Vec::new();
    let mut first_visual_line = true;

    for logical_line in text.split('\n') {
        if logical_line.is_empty() {
            lines.push(Line::default());
            first_visual_line = false;
            continue;
        }

        for wrapped in wrap_logical_line(logical_line, available_width) {
            let prefix = if first_visual_line {
                first_prefix
            } else {
                continuation_prefix
            };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{wrapped}"),
                style,
            )));
            first_visual_line = false;
        }
    }

    lines
}

fn render_hanging_pre_block(
    pre: &PreBlock,
    theme: &UiTheme,
    width: u16,
    first_prefix: &str,
    continuation_prefix: &str,
    remaining_logical_lines: usize,
) -> (Vec<RenderedLine>, usize, usize) {
    let total_logical_lines = pre.lines.len();
    let used_logical_lines = total_logical_lines.min(remaining_logical_lines);
    let available_width = content_width(usize::from(width), display_width(first_prefix));
    let mut lines = Vec::new();
    let mut first_visual_line = true;

    for line in pre.lines.iter().take(used_logical_lines) {
        let style = match line.kind {
            RenderedPreLineKind::Add => theme.diff_add,
            RenderedPreLineKind::Delete => theme.diff_delete,
            RenderedPreLineKind::Context => theme.pre_text,
        };

        for wrapped in wrap_logical_line(&line.text, available_width) {
            let prefix = if first_visual_line {
                first_prefix
            } else {
                continuation_prefix
            };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{wrapped}"),
                style,
            )));
            first_visual_line = false;
        }
    }

    (lines, used_logical_lines, total_logical_lines)
}

pub(crate) fn split_and_wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let sanitized = sanitize_terminal_text(text);
    let mut lines = Vec::new();

    for logical_line in sanitized.split('\n') {
        lines.extend(wrap_logical_line(logical_line, width));
    }

    lines
}

pub(super) fn wrap_logical_line(logical_line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if logical_line.is_empty() {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;

    for ch in logical_line.chars() {
        let ch_width = char_display_width(ch);
        if current_width > 0 && current_width + ch_width > width {
            lines.push(current);
            current = String::new();
            current_width = 0;
        }

        current.push(ch);
        current_width += ch_width;
    }

    if !current.is_empty() {
        lines.push(current);
    }

    lines
}

fn char_display_width(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

fn display_width(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

fn line_display_width(line: &RenderedLine) -> usize {
    line.spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
}

fn content_width(width: usize, indent_width: usize) -> usize {
    if width == 0 {
        usize::MAX
    } else {
        width
            .saturating_sub(indent_width)
            .saturating_sub(SESSION_WRAP_RIGHT_MARGIN)
            .max(1)
    }
}

fn item_kind_style(kind: ItemKind, theme: &UiTheme) -> Style {
    match kind {
        ItemKind::Thinking => theme.thinking_accent,
        ItemKind::Question => theme.accent_bold,
        ItemKind::Shell => theme.shell_accent,
        ItemKind::Search => theme.search_accent,
        ItemKind::Read => theme.read_accent,
        ItemKind::Write => theme.edit_accent,
        ItemKind::Edit => theme.edit_accent,
        ItemKind::Web => theme.web_accent,
        ItemKind::Docs => theme.docs_accent,
        ItemKind::Git => theme.git_accent,
        ItemKind::Permission => theme.permission_accent,
        ItemKind::Error => theme.error_accent,
        ItemKind::Unknown => theme.item_card_prefix,
    }
}

fn badge_style(tone: BadgeTone, theme: &UiTheme) -> Style {
    match tone {
        BadgeTone::Ok => theme.badge_ok,
        BadgeTone::Warn => theme.badge_warn,
        BadgeTone::Bad => theme.badge_bad,
        BadgeTone::Info => theme.badge_info,
        #[cfg(test)]
        BadgeTone::Edit => theme.badge_edit,
    }
}

#[cfg(test)]
pub(crate) fn render_session_lines(session: &Session) -> RenderedSession {
    render_session_lines_with_style(session, &crate::ui::theme::default_theme(), 0)
}

#[cfg(test)]
pub(crate) fn render_session_lines_with_style(
    session: &Session,
    theme: &UiTheme,
    width: u16,
) -> RenderedSession {
    render_session_lines_with_style_and_tick(session, theme, width, 0)
}

pub(crate) fn render_session_lines_with_style_and_tick(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
) -> RenderedSession {
    render_session_lines_with_live_shell_output(
        session,
        theme,
        width,
        thinking_tick,
        &HashMap::new(),
    )
}

pub(crate) fn render_session_lines_with_live_shell_output(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
) -> RenderedSession {
    render_session_content(
        session,
        theme,
        width,
        thinking_tick,
        live_shell_output,
        true,
    )
}

pub(crate) fn render_session_content(
    session: &Session,
    theme: &UiTheme,
    width: u16,
    thinking_tick: usize,
    live_shell_output: &HashMap<crate::agent::types::ItemId, Vec<ShellOutputChunk>>,
    assignment_banner: bool,
) -> RenderedSession {
    let mut rendered = RenderedSession::default();
    let mut stable_prefix_open = true;
    if let Some(delegation) = session.delegation().filter(|_| assignment_banner) {
        let mut text = format!(
            "Assignment from agent {} ({})\n{}",
            delegation.delegating_session_id, delegation.label, delegation.assignment.text
        );
        if let Some(crate::agent::types::RunOutcome::Failed { error, .. }) = &delegation.outcome {
            text.push_str(&format!("\nRun failed: {error}"));
        }
        let lines = render_blocks_to_lines(
            &RenderedBlocks {
                blocks: vec![RenderBlock::UserBlock(UserBlock { text })],
            },
            theme,
            width,
        );
        let stable_until = Some(lines.len());
        push_rendered_lines(&mut rendered, lines, stable_until);
    }

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                if user.status != crate::agent::types::UserTurnStatus::Done {
                    stable_prefix_open = false;
                }
                let blocks = project_user_blocks(user);
                if blocks.is_empty() {
                    continue;
                }
                let lines = render_blocks_to_lines(&RenderedBlocks { blocks }, theme, width);
                let separator_count = if rendered.lines.is_empty() { 0 } else { 1 };
                let lines = prepend_blank_lines(lines, separator_count, Style::default(), width);
                let stable_until = if stable_prefix_open {
                    Some(rendered.lines.len() + lines.len())
                } else {
                    None
                };
                push_rendered_lines(&mut rendered, lines, stable_until);
            }
            Turn::DelegatedResult(result) => {
                let lines = super::agents::final_lines(result.attribution(), theme, width);
                let lines = prepend_blank_lines(
                    lines,
                    usize::from(!rendered.lines.is_empty()),
                    Style::default(),
                    width,
                );
                let stable_until = stable_prefix_open.then_some(rendered.lines.len() + lines.len());
                push_rendered_lines(&mut rendered, lines, stable_until);
            }
            Turn::Assistant(assistant) => {
                let mut turn_started = false;
                for projected in project_assistant_blocks_with_live_shell_output(
                    &assistant.items,
                    thinking_tick,
                    live_shell_output,
                ) {
                    let ProjectedAssistantBlock { block, streaming } = projected;

                    let lines = render_blocks_to_lines(
                        &RenderedBlocks {
                            blocks: vec![block],
                        },
                        theme,
                        width,
                    );
                    if lines.is_empty() {
                        continue;
                    }

                    let block_separator_count = if turn_started || !rendered.lines.is_empty() {
                        1
                    } else {
                        0
                    };
                    let lines =
                        prepend_blank_lines(lines, block_separator_count, Style::default(), width);

                    match assistant.status {
                        TurnStatus::Finalized | TurnStatus::Interrupted => {
                            let stable_until = if stable_prefix_open {
                                Some(rendered.lines.len() + lines.len())
                            } else {
                                None
                            };
                            push_rendered_lines(&mut rendered, lines, stable_until);
                        }
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => match streaming
                        {
                            AssistantBlockStreaming::Answer { response_text } => {
                                if response_text.is_empty() {
                                    stable_prefix_open = false;
                                    continue;
                                }

                                let stable_response_line_count =
                                    streaming_stable_response_line_count(&response_text, width);
                                let stable_line_count = if stable_prefix_open {
                                    if stable_response_line_count == 0 {
                                        0
                                    } else {
                                        block_separator_count + stable_response_line_count
                                    }
                                } else {
                                    0
                                };
                                let line_count = lines.len();
                                let stable_until = if stable_prefix_open {
                                    Some(rendered.lines.len() + stable_line_count)
                                } else {
                                    None
                                };
                                push_rendered_lines(&mut rendered, lines, stable_until);

                                if stable_line_count < line_count {
                                    stable_prefix_open = false;
                                }
                                turn_started = true;
                                continue;
                            }
                            AssistantBlockStreaming::ItemCard {
                                stable_while_streaming,
                            } => {
                                if !stable_while_streaming {
                                    stable_prefix_open = false;
                                    push_rendered_lines(&mut rendered, lines, None);
                                } else {
                                    let stable_until = if stable_prefix_open {
                                        Some(rendered.lines.len() + lines.len())
                                    } else {
                                        None
                                    };
                                    push_rendered_lines(&mut rendered, lines, stable_until);
                                }
                            }
                        },
                    }

                    turn_started = true;
                }

                if matches!(
                    assistant.status,
                    TurnStatus::Streaming | TurnStatus::AwaitingToolResponse
                ) && assistant.items.iter().any(
                    |item| matches!(item, Item::Response(response) if response.text.is_empty()),
                ) {
                    stable_prefix_open = false;
                }
            }
            Turn::Summary(_) => {}
        }
    }

    rendered
}

fn streaming_stable_response_line_count(text: &str, width: u16) -> usize {
    let sanitized = sanitize_terminal_text(text);
    let stable_logical_line_count = sanitized.matches('\n').count();
    if stable_logical_line_count == 0 {
        return 0;
    }

    let stable_prefix = sanitized
        .split('\n')
        .take(stable_logical_line_count)
        .collect::<Vec<_>>()
        .join("\n");
    split_and_wrap_lines(
        &stable_prefix,
        content_width(usize::from(width), display_width(" ")),
    )
    .len()
}

fn push_rendered_lines(
    rendered: &mut RenderedSession,
    lines: Vec<RenderedLine>,
    stable_until: Option<usize>,
) {
    rendered.lines.extend(lines);
    if let Some(stable_until) = stable_until {
        rendered.stable_line_count = stable_until;
    }
}

pub(crate) fn plan_line_commit(
    rendered: &RenderedSession,
    committed_line_count: usize,
    stream_height: u16,
) -> LineCommitPlan {
    let stream_height = usize::from(stream_height);
    let commit_until = rendered.stable_line_count;
    let next_committed_line_count = committed_line_count.max(commit_until);

    let newly_committed_start = committed_line_count.min(rendered.lines.len());
    let newly_committed_end = next_committed_line_count.min(rendered.lines.len());
    let newly_committed = if newly_committed_start < newly_committed_end {
        rendered.lines[newly_committed_start..newly_committed_end].to_vec()
    } else {
        Vec::new()
    };

    // Viewport clipping does not commit or discard the hidden unstable lines.
    let visible_start = next_committed_line_count
        .max(rendered.lines.len().saturating_sub(stream_height))
        .min(rendered.lines.len());
    let visible_tail = rendered.lines[visible_start..].to_vec();

    LineCommitPlan {
        newly_committed,
        next_committed_line_count,
        visible_tail,
    }
}

fn user_turn_text(user: &UserTurn) -> String {
    user.text()
}

#[cfg(test)]
mod tests;
