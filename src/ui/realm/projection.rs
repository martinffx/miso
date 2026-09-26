use crate::agent::shell::{ShellOutputChunk, ShellResult, parse_shell_input};
use crate::agent::types::{
    Item, ReasoningItemStatus, Session, ToolItemStatus, Turn, TurnStatus, UserTurn,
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
    stable_while_streaming: bool,
    response_text: Option<String>,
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
        Turn::Summary(_) => Vec::new(),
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
            .filter(|tool| tool.name == "skill")
            .map(|tool| RenderBlock::ItemCard(skill_receipt(tool))),
    );
    blocks
}

fn skill_receipt(tool: &crate::agent::types::ToolItem) -> ItemCard {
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
    };
    let mut lines = Vec::new();
    let directory = field("base_directory");
    if !directory.is_empty() {
        lines.push(format!("source: {directory}"));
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
        title: format!("Skill {}", field("name")),
        summary: Some(field("arguments").to_string()),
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
        stable_while_streaming: false,
        response_text: Some(response_text),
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
                stable_while_streaming: !state.empty_response_before
                    && thinking.status == ReasoningItemStatus::Completed,
                response_text: None,
            })
        }
        Item::Tool(tool) => {
            if tool.name == "skill" {
                return Some(ProjectedAssistantBlock {
                    block: RenderBlock::ItemCard(skill_receipt(tool)),
                    stable_while_streaming: !state.empty_response_before
                        && matches!(
                            tool.status,
                            ToolItemStatus::Completed | ToolItemStatus::Failed
                        ),
                    response_text: None,
                });
            }
            let mut kind = ItemKind::from_tool_name(&tool.name);
            let classify_diff_lines = kind == ItemKind::Edit;
            let question = (tool.name == "question")
                .then(|| question_body(tool))
                .flatten();
            let specialized_question = question.is_some();
            if specialized_question {
                kind = ItemKind::Question;
            }
            let mut body = Vec::new();
            if let Some(question) = question {
                body = question;
            } else if tool.name == "shell" {
                body = shell_body(tool, live_shell_output.get(&tool.id()));
            } else if tool.name != "todo" && !tool.input.is_empty() {
                body.push(RenderedContentBlock::Pre(pre_block(
                    &tool.input,
                    classify_diff_lines,
                )));
            }
            if !specialized_question
                && tool.name != "shell"
                && tool.name != "todo"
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
                && tool.name != "shell"
                && tool.name != "todo"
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
                    } else if tool.name == "todo" {
                        tool.result().map(|result| match result.status {
                            crate::tool::ToolStatus::Completed => result
                                .output
                                .as_ref()
                                .map(|output| output.text.clone())
                                .unwrap_or_default(),
                            crate::tool::ToolStatus::Failed | crate::tool::ToolStatus::Denied => {
                                result.model_content()
                            }
                            crate::tool::ToolStatus::Cancelled => {
                                "Checklist update cancelled.".into()
                            }
                            crate::tool::ToolStatus::Interrupted => {
                                "Checklist update interrupted.".into()
                            }
                        })
                    } else if tool.name == "shell" {
                        parse_shell_input(&tool.input)
                            .ok()
                            .map(|input| input.command)
                    } else {
                        summarize_tool_input(&tool.input)
                    },
                    badge: Some(BadgeRender::from_status(tool.status)),
                    body,
                }),
                stable_while_streaming: !state.empty_response_before
                    && matches!(
                        tool.status,
                        ToolItemStatus::Completed | ToolItemStatus::Failed
                    ),
                response_text: None,
            })
        }
    }
}

fn question_body(tool: &crate::agent::types::ToolItem) -> Option<Vec<RenderedContentBlock>> {
    use crate::agent::question::{QuestionAnswer, QuestionRequest, QuestionResult};
    let request: QuestionRequest = serde_json::from_str(&tool.input).ok()?;
    request.validate_structure().ok()?;
    let result = tool.result();
    let batch = if tool.status == ToolItemStatus::Completed {
        let data = result?.output.as_ref()?.data.as_deref()?;
        Some(serde_json::from_value::<QuestionResult>(data.clone()).ok()?)
    } else {
        None
    };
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
    let process = common
        .output
        .as_ref()
        .and_then(|output| output.data.as_ref())
        .and_then(|data| serde_json::from_value::<ShellResult>((**data).clone()).ok());
    let Some(result) = process else {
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

fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }

    let mut result = String::new();
    let mut used_width = 0;
    for ch in text.chars() {
        let ch_width = char_display_width(ch);
        if used_width > 0 && used_width + ch_width > max_width {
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
    let mut rendered = RenderedSession::default();
    let mut stable_prefix_open = true;
    if let Some(delegation) = session.delegation() {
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
            Turn::Assistant(assistant) => {
                if let Some(attribution) = assistant.attribution() {
                    let outcome = match &attribution.outcome {
                        crate::agent::types::RunOutcome::Completed { .. } => "completed",
                        crate::agent::types::RunOutcome::Failed { .. } => "failed · incomplete",
                        crate::agent::types::RunOutcome::Cancelled { .. } => {
                            "cancelled · incomplete"
                        }
                        crate::agent::types::RunOutcome::Interrupted { .. } => {
                            "interrupted · incomplete"
                        }
                    };
                    let mut text = format!(
                        "Result from {} · {} · {} · {}",
                        attribution.definition,
                        attribution.label,
                        attribution.child_session_id,
                        outcome
                    );
                    if let crate::agent::types::RunOutcome::Failed { error, .. } =
                        &attribution.outcome
                    {
                        text.push_str(&format!("\nError: {error}"));
                    }
                    let lines = render_blocks_to_lines(
                        &RenderedBlocks {
                            blocks: vec![RenderBlock::UserBlock(UserBlock { text })],
                        },
                        theme,
                        width,
                    );
                    let lines = prepend_blank_lines(
                        lines,
                        usize::from(!rendered.lines.is_empty()),
                        Style::default(),
                        width,
                    );
                    let stable_until =
                        stable_prefix_open.then_some(rendered.lines.len() + lines.len());
                    push_rendered_lines(&mut rendered, lines, stable_until);
                }
                let mut turn_started = false;
                for projected in project_assistant_blocks_with_live_shell_output(
                    &assistant.items,
                    thinking_tick,
                    live_shell_output,
                ) {
                    let ProjectedAssistantBlock {
                        block,
                        stable_while_streaming,
                        response_text,
                    } = projected;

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
                        TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => {
                            if let Some(response_text) = response_text {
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
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, SummaryTurn,
        ToolItem, ToolItemStatus, TurnId, UserItem, UserTurnStatus,
    };
    use crate::ui::theme::default_theme;
    use chrono::{DateTime, Utc};
    use uuid::Uuid;

    #[test]
    fn failed_skill_receipt_keeps_error_and_sanitizes_untrusted_arguments() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call(
                "p",
                "c",
                "skill",
                serde_json::json!({"name":"review", "arguments":"bad\u{1b}[31margs"}).to_string(),
            )
            .unwrap();
        session
            .settle_provider_tool(
                id,
                crate::tool::ToolResult::from_execution(
                    Err(crate::tool::ToolError::failure(
                        "unknown_skill",
                        "skill missing",
                    )),
                    false,
                ),
            )
            .unwrap();
        session.finalize_assistant_turn().unwrap();
        let text = line_texts(&render_session_lines(&session).lines).join("\n");
        assert!(text.contains("Skill review"));
        assert!(text.contains("badargs"));
        assert!(text.contains("unknown_skill"));
        assert!(text.contains("failed"));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn skill_receipts_show_name_arguments_and_source_without_body_for_both_origins() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call(
                "provider",
                "call",
                "skill",
                r#"{"name":"review","arguments":"focus"}"#,
            )
            .unwrap();
        session
            .prepare_provider_tool(
                id,
                crate::tool::GateRequest::new(
                    serde_json::json!({"name":"review", "arguments":"focus"}),
                ),
            )
            .unwrap();
        session.start_provider_tool_item(id).unwrap();
        session.settle_provider_tool(id, crate::tool::ToolResult::from_execution(Ok(crate::tool::ToolOutput {
            text: "SECRET FULL INSTRUCTIONS".into(),
            data: Some(Box::new(serde_json::json!({"name":"review", "arguments":"focus\u{1b}[31m", "base_directory":"/deleted/review"}))),
            ui: None, source_sha256: Some("hash".into()),
        }), true)).unwrap();
        session.finalize_assistant_turn().unwrap();
        let Turn::Assistant(assistant) = &session.turns[0] else {
            unreachable!()
        };
        let Item::Tool(tool) = &assistant.items[0] else {
            unreachable!()
        };
        let mut user = user_turn(Uuid::new_v4(), "/review focus");
        let Turn::User(turn) = &mut user else {
            unreachable!()
        };
        let mut user_tool = tool.clone();
        user_tool.id = Uuid::new_v4();
        user_tool.provider_item_id = None;
        user_tool.call_id = Some("user-call".into());
        turn.tool_items.push(user_tool);
        session.turns.push(user);
        let replay: Session =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        let rendered = render_session_lines(&replay);
        let text = line_texts(&rendered.lines).join("\n");
        assert!(!text.contains("SECRET FULL"));
        assert!(!text.contains('\u{1b}'));
        assert_eq!(text.matches("source: /deleted/review").count(), 2);
        assert!(text.contains("focus"));
        let blocks = project_session_blocks(&replay);
        assert_eq!(
            blocks
                .blocks
                .iter()
                .filter(|b| matches!(b, RenderBlock::ItemCard(_)))
                .count(),
            2
        );
    }

    fn timestamp() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap()
    }

    #[test]
    fn todo_history_shows_acknowledgements_and_errors_without_checklist_bodies() {
        use crate::tool::{ToolError, ToolOutput, ToolResult};
        for result in [
            ToolResult::from_execution(
                Ok(ToolOutput {
                    text: "Checklist updated: 1 items.".into(),
                    data: Some(Box::new(
                        serde_json::json!({"todos": [{"content": "private task description", "status": "todo"}]}),
                    )),
                    ..Default::default()
                }),
                true,
            ),
            ToolResult::from_execution(
                Err(ToolError::failure(
                    "invalid_arguments",
                    "only one active item",
                )),
                true,
            ),
        ] {
            let mut session = Session::default();
            session.start_assistant_turn();
            let id = session
                .append_provider_tool_call(
                    "p",
                    "c",
                    "todo",
                    r#"{"todos":[{"content":"private task description","status":"todo"}]}"#,
                )
                .unwrap();
            session
                .prepare_provider_tool(
                    id,
                    crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
                )
                .unwrap();
            session.start_provider_tool_item(id).unwrap();
            let expected = if result.status == crate::tool::ToolStatus::Completed {
                "Checklist updated"
            } else {
                "invalid_arguments"
            };
            session.settle_provider_tool(id, result).unwrap();
            session.finalize_assistant_turn().unwrap();
            let rendered = render_session_lines(&session)
                .lines
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(rendered.contains(expected), "{rendered}");
            assert!(!rendered.contains("private task description"), "{rendered}");
            assert!(!rendered.contains("\"todos\""), "{rendered}");
        }
    }

    fn user_turn(id: TurnId, text: &str) -> Turn {
        Turn::User(UserTurn {
            id,
            started_at: timestamp(),
            ended_at: timestamp(),
            items: vec![UserItem {
                skill_request: None,
                text: text.to_string(),
            }],
            tool_items: Vec::new(),
            status: UserTurnStatus::Done,
        })
    }

    fn user_turn_with_items(id: TurnId, items: &[&str], status: UserTurnStatus) -> Turn {
        Turn::User(UserTurn {
            id,
            started_at: timestamp(),
            ended_at: timestamp(),
            items: items
                .iter()
                .map(|text| UserItem {
                    skill_request: None,
                    text: (*text).to_string(),
                })
                .collect(),
            tool_items: Vec::new(),
            status,
        })
    }

    fn assistant_turn(status: TurnStatus, chunks: &[&str]) -> Turn {
        assistant_turn_with_items(
            status,
            chunks
                .iter()
                .map(|text| {
                    Item::Response(ResponseItem {
                        id: Uuid::new_v4(),
                        text: (*text).to_string(),
                    })
                })
                .collect(),
        )
    }

    fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
        Turn::Assistant(AssistantTurn {
            attribution: None,
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
            items,
            status,
        })
    }

    fn thinking_item(text: &str, status: ReasoningItemStatus) -> Item {
        Item::Reasoning(ReasoningItem::new(text, status))
    }

    fn summary_turn(text: &str) -> Turn {
        Turn::Summary(SummaryTurn {
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: timestamp(),
            summary: text.to_string(),
        })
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

    #[test]
    fn delegated_assignment_and_imported_failure_show_their_origin() {
        use crate::agent::types::{
            AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
        };
        let mut root = Session::new();
        let mut child = Session::new();
        child.delegation = Some(Box::new(DelegationMetadata {
            delegating_session_id: root.id(),
            spawn_tool_call_id: "spawn".into(),
            definition: "general".into(),
            label: "Research".into(),
            assignment: DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Find facts".into(),
            },
            outcome: Some(RunOutcome::Failed {
                error: "provider unavailable".into(),
                incomplete_response: "partial findings".into(),
            }),
        }));
        let child_text = render_session_lines(&child)
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(child_text.contains("Assignment from agent"));
        assert!(child_text.contains("provider unavailable"));
        assert!(root.import_child_result(&child));
        let root_text = render_session_lines(&root)
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(root_text.contains("Result from general"));
        assert!(root_text.contains("failed · incomplete"));
        assert!(root_text.contains("provider unavailable"));
        assert!(root_text.contains("partial findings"));
    }

    #[test]
    fn unaccepted_user_turn_blocks_stable_prefix_until_done() {
        for status in [
            crate::agent::types::UserTurnStatus::Pending,
            crate::agent::types::UserTurnStatus::Materializing,
            crate::agent::types::UserTurnStatus::Ready,
            crate::agent::types::UserTurnStatus::Submitting,
        ] {
            let mut session = Session::default();
            session.create_pending_user_turn(crate::agent::types::UserMessage::new("rejectable"));
            let Turn::User(user) = &mut session.turns[0] else {
                panic!("user");
            };
            user.status = status;
            session
                .turns
                .push(assistant_turn(TurnStatus::Finalized, &["later"]));
            let rendered = render_session_lines_with_style_and_tick(
                &session,
                &crate::ui::theme::default_theme(),
                80,
                0,
            );
            assert_eq!(rendered.stable_line_count, 0);
            assert!(!rendered.lines.is_empty());
            session.turns.remove(0);
            let after = render_session_lines_with_style_and_tick(
                &session,
                &crate::ui::theme::default_theme(),
                80,
                0,
            );
            assert!(after.stable_line_count > 0);
        }
    }

    #[test]
    fn finalized_user_and_assistant_turns_render_as_stable_lines() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "hello"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["> hello", "", "⏺ hi", "  there"]
        );
        assert_eq!(rendered.stable_line_count, 4);
    }

    #[test]
    fn finalized_exchanges_are_separated_by_blank_lines() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "hello"));
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["Hello! How can I help?"],
        ));
        session.turns.push(user_turn(Uuid::new_v4(), "hi!"));
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["Hi! What would you like to work on?"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            [
                "> hello",
                "",
                "⏺ Hello! How can I help?",
                "",
                "> hi!",
                "",
                "⏺ Hi! What would you like to work on?",
            ]
        );
        assert_eq!(rendered.stable_line_count, 7);
    }

    #[test]
    fn multi_item_user_turns_render_in_submission_order() {
        let mut session = Session::default();
        session.turns.push(user_turn_with_items(
            Uuid::new_v4(),
            &["first", "second", "third"],
            UserTurnStatus::Done,
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["> first", "> ", "> second", "> ", "> third"]
        );
        assert_eq!(rendered.stable_line_count, 5);
    }

    #[test]
    fn streaming_assistant_trailing_partial_line_is_not_stable() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Streaming,
            &["complete one\ncomplete two\npartial"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["⏺ complete one", "  complete two", "  partial"]
        );
        assert_eq!(rendered.stable_line_count, 2);
    }

    #[test]
    fn streaming_response_separator_stays_with_unstable_partial() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "hello"));
        session.turns.push(assistant_turn(
            TurnStatus::Streaming,
            &["Hello! How can I help?"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["> hello", "", "⏺ Hello! How can I help?"]
        );
        assert_eq!(rendered.stable_line_count, 1);

        let plan = plan_line_commit(&rendered, 0, 1);

        assert_eq!(line_texts(&plan.newly_committed), ["> hello"]);
        assert_eq!(line_texts(&plan.visible_tail), ["⏺ Hello! How can I help?"]);
    }

    #[test]
    fn rendered_lines_are_sanitized() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["safe\u{1b}[31munsafe"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["⏺ safeunsafe"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn commit_plan_commits_all_stable_lines_immediately() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["one\ntwo\nthree\nfour"],
        ));
        let rendered = render_session_lines(&session);

        let plan = plan_line_commit(&rendered, 0, 2);

        assert_eq!(
            line_texts(&plan.newly_committed),
            ["⏺ one", "  two", "  three", "  four"]
        );
        assert_eq!(plan.next_committed_line_count, 4);
        assert!(plan.visible_tail.is_empty());
    }

    #[test]
    fn commit_plan_never_moves_cursor_backward() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["one\ntwo"]));
        let rendered = render_session_lines(&session);

        let plan = plan_line_commit(&rendered, 2, 10);

        assert!(plan.newly_committed.is_empty());
        assert_eq!(plan.next_committed_line_count, 2);
    }

    #[test]
    fn commit_plan_clips_the_viewport_but_retains_unstable_lines_for_later_commit() {
        let mut rendered = RenderedSession {
            lines: [
                "stable one",
                "stable two",
                "unstable one",
                "unstable two",
                "partial",
            ]
            .into_iter()
            .map(|line| Line::from(line.to_string()))
            .collect(),
            stable_line_count: 2,
        };

        let plan = plan_line_commit(&rendered, 0, 1);

        assert_eq!(
            line_texts(&plan.newly_committed),
            ["stable one", "stable two"]
        );
        assert_eq!(plan.next_committed_line_count, 2);
        assert_eq!(line_texts(&plan.visible_tail), ["partial"]);
        rendered.stable_line_count = rendered.lines.len();
        let accepted = plan_line_commit(&rendered, plan.next_committed_line_count, 1);
        assert_eq!(
            line_texts(&accepted.newly_committed),
            ["unstable one", "unstable two", "partial"]
        );
        assert!(accepted.visible_tail.is_empty());
    }

    #[test]
    fn interrupted_assistant_turns_are_stable() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["⏺ cut off"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn interrupted_assistant_tool_output_renders_with_assistant_history() {
        let mut session = Session::default();
        session.turns.push(Turn::Assistant(AssistantTurn {
            attribution: None,
            id: Uuid::new_v4(),
            started_at: timestamp(),
            ended_at: Some(timestamp()),
            items: vec![
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: "assistant asks:".to_string(),
                }),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "approval".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "Need approval?".to_string(),
                    output: (Some("approved".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }),
            ],
            status: TurnStatus::Interrupted,
        }));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            [
                "⏺ assistant asks:",
                "",
                "⏺ approval(Need approval?)",
                "  - Need approval?",
                "    approved",
            ]
        );
        assert_eq!(rendered.stable_line_count, 5);
    }

    #[test]
    fn pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
        );
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn multi_item_pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
        session.turns.push(user_turn_with_items(
            Uuid::new_v4(),
            &["follow up", "with detail"],
            UserTurnStatus::Pending,
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            [
                "> first",
                "",
                "⏺ stable",
                "  partial",
                "",
                "> follow up",
                "> ",
                "> with detail",
            ]
        );
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn pending_user_turns_after_empty_streaming_assistant_remain_uncommitted() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &[""]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["> first", "", "> follow up"]);
        assert_eq!(rendered.stable_line_count, 1);

        let plan = plan_line_commit(&rendered, 0, 1);
        assert_eq!(line_texts(&plan.newly_committed), ["> first"]);
        assert_eq!(line_texts(&plan.visible_tail), ["> follow up"]);
    }

    #[test]
    fn later_assistant_deltas_stay_above_later_pending_user_turns() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "first"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
        session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

        let rendered = render_session_lines(&session);
        assert_eq!(
            line_texts(&rendered.lines),
            ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
        );

        let Turn::Assistant(assistant) = &mut session.turns[1] else {
            panic!("expected assistant turn");
        };
        let Item::Response(response) = &mut assistant.items[0] else {
            panic!("expected response item");
        };
        response.text.push_str(" more");

        let rendered = render_session_lines(&session);
        assert_eq!(
            line_texts(&rendered.lines),
            [
                "> first",
                "",
                "⏺ stable",
                "  partial more",
                "",
                "> follow up"
            ]
        );
    }

    #[test]
    fn consecutive_response_items_merge_into_one_answer_block() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hello", " world"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["⏺ hello world"]);
        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn tool_name_mapping_covers_known_and_unknown_prefixes() {
        assert_eq!(ItemKind::from_tool_name("bash"), ItemKind::Shell);
        assert_eq!(ItemKind::from_tool_name("search-files"), ItemKind::Search);
        assert_eq!(ItemKind::from_tool_name("read_text_file"), ItemKind::Read);
        assert_eq!(ItemKind::from_tool_name("write_file"), ItemKind::Write);
        assert_eq!(ItemKind::from_tool_name("apply_patch"), ItemKind::Edit);
        assert_eq!(ItemKind::from_tool_name("webfetch"), ItemKind::Web);
        assert_eq!(
            ItemKind::from_tool_name("context7_query-docs"),
            ItemKind::Docs
        );
        assert_eq!(ItemKind::from_tool_name("git_status"), ItemKind::Git);
        assert_eq!(
            ItemKind::from_tool_name("permission_request"),
            ItemKind::Permission
        );
        assert_eq!(ItemKind::from_tool_name("error"), ItemKind::Error);
        assert_eq!(ItemKind::from_tool_name("mystery-tool"), ItemKind::Unknown);
    }

    #[test]
    fn write_and_edit_tool_cards_are_visibly_distinct() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: Some("fc_write".to_string()),
                    call_id: Some("call_write".to_string()),
                    name: "write".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "{\"path\":\"new.txt\"}".to_string(),
                    output: (Some("created new.txt".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: Some("fc_edit".to_string()),
                    call_id: Some("call_edit".to_string()),
                    name: "edit".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "{\"path\":\"old.txt\"}".to_string(),
                    output: (Some("updated old.txt".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }),
            ],
        ));

        let blocks = project_session_blocks(&session);

        let [RenderBlock::ItemCard(write), RenderBlock::ItemCard(edit)] = blocks.blocks.as_slice()
        else {
            panic!("expected write and edit cards");
        };
        assert_eq!(write.title, "write");
        assert_eq!(edit.title, "edit");
        assert_ne!(write.kind, edit.kind);
    }

    #[test]
    fn status_to_badge_mapping_covers_all_tool_statuses() {
        assert_eq!(
            BadgeRender::from_status(ToolItemStatus::Pending),
            BadgeRender::new("pending", BadgeTone::Warn)
        );
        assert_eq!(
            BadgeRender::from_status(ToolItemStatus::Running),
            BadgeRender::new("running", BadgeTone::Info)
        );
        assert_eq!(
            BadgeRender::from_status(ToolItemStatus::Completed),
            BadgeRender::new("completed", BadgeTone::Ok)
        );
        assert_eq!(
            BadgeRender::from_status(ToolItemStatus::Failed),
            BadgeRender::new("failed", BadgeTone::Bad)
        );
        assert_eq!(
            BadgeRender::from_status(ToolItemStatus::Cancelled),
            BadgeRender::new("cancelled", BadgeTone::Warn)
        );
    }

    #[test]
    fn tool_pre_blocks_are_sanitized_before_rendering() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Completed,
                input: String::new(),
                output: (Some("safe\u{1b}[31munsafe".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            })],
        ));

        let blocks = project_session_blocks(&session);

        let [RenderBlock::ItemCard(card)] = blocks.blocks.as_slice() else {
            panic!("expected one tool card");
        };
        let [RenderedContentBlock::Pre(pre)] = card.body.as_slice() else {
            panic!("expected one pre block");
        };
        assert_eq!(pre.lines[0].text, "safeunsafe");
        assert_eq!(pre.lines[0].kind, RenderedPreLineKind::Context);
    }

    #[test]
    fn only_edit_tool_pre_blocks_classify_diff_lines() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "bash".to_string(),
                    status: ToolItemStatus::Completed,
                    input: String::new(),
                    output: (Some("+passed\n-rw-r--r--".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "apply_patch".to_string(),
                    status: ToolItemStatus::Completed,
                    input: String::new(),
                    output: (Some("-old\n+new".to_string())).map(|text| {
                        crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                    }),
                }),
            ],
        ));

        let blocks = project_session_blocks(&session);

        let [RenderBlock::ItemCard(shell), RenderBlock::ItemCard(edit)] = blocks.blocks.as_slice()
        else {
            panic!("expected shell and edit cards");
        };
        let [RenderedContentBlock::Pre(shell_pre)] = shell.body.as_slice() else {
            panic!("expected shell pre block");
        };
        let [RenderedContentBlock::Pre(edit_pre)] = edit.body.as_slice() else {
            panic!("expected edit pre block");
        };

        assert_eq!(shell.kind, ItemKind::Shell);
        assert_eq!(shell_pre.lines[0].kind, RenderedPreLineKind::Context);
        assert_eq!(shell_pre.lines[1].kind, RenderedPreLineKind::Context);
        assert_eq!(edit.kind, ItemKind::Edit);
        assert_eq!(edit_pre.lines[0].kind, RenderedPreLineKind::Delete);
        assert_eq!(edit_pre.lines[1].kind, RenderedPreLineKind::Add);
    }

    #[test]
    fn user_turns_produce_user_blocks() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "ship it"));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::UserBlock(UserBlock {
                text: "ship it".to_string(),
            })]
        );
    }

    #[test]
    fn assistant_response_items_produce_answer_blocks_in_item_order() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: "first".to_string(),
                }),
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: "second".to_string(),
                }),
            ],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "firstsecond".to_string(),
                })],
            })]
        );
    }

    #[test]
    fn thinking_items_produce_thinking_item_cards() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![thinking_item(
                "inspect the scrollback model",
                ReasoningItemStatus::Completed,
            )],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "+ Thought: inspect the scrollback model".to_string(),
                summary: None,
                badge: None,
                body: Vec::new(),
            })]
        );
    }

    #[test]
    fn running_thinking_items_use_spinner_prefix() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![thinking_item(
                "inspect the live turn",
                ReasoningItemStatus::Running,
            )],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "⠋ Thought: inspect the live turn".to_string(),
                summary: None,
                badge: None,
                body: Vec::new(),
            })]
        );
    }

    #[test]
    fn running_empty_thinking_items_use_status_placeholder() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![thinking_item("", ReasoningItemStatus::Running)],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "⠋ thinking...".to_string(),
                summary: None,
                badge: None,
                body: Vec::new(),
            })]
        );
    }

    #[test]
    fn completed_empty_thinking_items_are_hidden() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![thinking_item("", ReasoningItemStatus::Completed)],
        ));

        let projected = project_session_blocks(&session);

        assert!(projected.blocks.is_empty());
    }

    #[test]
    fn tool_items_produce_item_cards_with_input_and_output_content() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Completed,
                input: "cargo test".to_string(),
                output: (Some("ok\n+passed".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            })],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Shell,
                title: "shell".to_string(),
                summary: Some("cargo test".to_string()),
                badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
                body: vec![
                    RenderedContentBlock::Pre(PreBlock {
                        lines: vec![RenderedPreLine {
                            text: "cargo test".to_string(),
                            kind: RenderedPreLineKind::Context,
                        }],
                    }),
                    RenderedContentBlock::Pre(PreBlock {
                        lines: vec![
                            RenderedPreLine {
                                text: "ok".to_string(),
                                kind: RenderedPreLineKind::Context,
                            },
                            RenderedPreLine {
                                text: "+passed".to_string(),
                                kind: RenderedPreLineKind::Context,
                            },
                        ],
                    }),
                ],
            })]
        );
    }

    #[test]
    fn summary_turns_are_ignored() {
        let mut session = Session::default();
        session.turns.push(summary_turn("summary"));

        let projected = project_session_blocks(&session);

        assert!(projected.blocks.is_empty());
    }

    #[test]
    fn multiple_assistant_items_retain_original_order() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                thinking_item("first", ReasoningItemStatus::Completed),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "read_text_file".to_string(),
                    status: ToolItemStatus::Running,
                    input: "src/ui/theme.rs".to_string(),
                    output: None,
                }),
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: "done".to_string(),
                }),
            ],
        ));

        let projected = project_session_blocks(&session);

        assert!(matches!(
            projected.blocks.as_slice(),
            [
                RenderBlock::ItemCard(ItemCard {
                    kind: ItemKind::Thinking,
                    ..
                }),
                RenderBlock::ItemCard(ItemCard {
                    kind: ItemKind::Read,
                    ..
                }),
                RenderBlock::AnswerBlock(_),
            ]
        ));
    }

    #[test]
    fn user_block_lines_are_padded_and_styled_to_stream_width() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "ship".to_string(),
            })],
        };
        let theme = default_theme();

        let lines = render_blocks_to_lines(&blocks, &theme, 10);

        assert_eq!(line_texts(&lines), ["> ship    "]);
        assert_eq!(lines[0].to_string().chars().count(), 10);
        assert_eq!(lines[0].style, theme.user_block);
        assert_eq!(line_background(&lines[0]), None);
        assert_eq!(first_span_style(&lines[0]), theme.user_block_text);
    }

    #[test]
    fn multi_line_user_turns_retain_consistent_indentation() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "first\nsecond".to_string(),
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 12);

        assert_eq!(line_texts(&lines), ["> first     ", "> second    "]);
    }

    #[test]
    fn wrapped_session_text_reserves_a_right_margin_before_wrapping() {
        let theme = default_theme();

        let user_lines = render_blocks_to_lines(
            &RenderedBlocks {
                blocks: vec![RenderBlock::UserBlock(UserBlock {
                    text: "123456789".to_string(),
                })],
            },
            &theme,
            10,
        );
        assert_eq!(line_texts(&user_lines), ["> 1234567 ", "> 89      "]);

        let answer_lines = render_blocks_to_lines(
            &RenderedBlocks {
                blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
                    blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                        text: "123456789".to_string(),
                    })],
                })],
            },
            &theme,
            10,
        );
        assert_eq!(line_texts(&answer_lines), ["⏺ 1234567 ", "  89      "]);
    }

    #[test]
    fn wrapped_session_text_uses_terminal_display_width() {
        let lines = render_blocks_to_lines(
            &RenderedBlocks {
                blocks: vec![RenderBlock::UserBlock(UserBlock {
                    text: "ab界cd".to_string(),
                })],
            },
            &default_theme(),
            8,
        );

        assert_eq!(line_texts(&lines), ["> ab界c ", "> d     "]);
    }

    #[test]
    fn streaming_response_stable_count_matches_wrapped_answer_indent() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Streaming,
            &["123456789\npartial"],
        ));

        let rendered = render_session_lines_with_style(&session, &default_theme(), 10);

        assert_eq!(rendered.stable_line_count, 2);
        assert_eq!(
            line_texts(&rendered.lines),
            ["⏺ 1234567 ", "  89      ", "  partial "]
        );
    }

    #[test]
    fn streaming_running_tool_items_remain_unstable() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Running,
                input: "ls".to_string(),
                output: None,
            })],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(rendered.stable_line_count, 0);
    }

    #[test]
    fn live_shell_output_is_rendered_without_persisting_streams() {
        let mut session = Session::default();
        let tool_id = Uuid::new_v4();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".to_string(),
                status: ToolItemStatus::Running,
                input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
                output: None,
            })],
        ));

        let rendered = render_session_lines_with_live_shell_output(
            &session,
            &default_theme(),
            80,
            0,
            &HashMap::from([(
                tool_id,
                vec![
                    ShellOutputChunk::Stdout("stdout".to_string()),
                    ShellOutputChunk::Stderr("stderr".to_string()),
                ],
            )]),
        );

        assert!(
            line_texts(&rendered.lines)
                .iter()
                .any(|line| line.contains("stdout"))
        );
        assert!(
            line_texts(&rendered.lines)
                .iter()
                .any(|line| line.contains("stderr"))
        );
    }

    #[test]
    fn runtime_tool_progress_uses_generic_fallback() {
        let mut session = Session::default();
        let tool_id = Uuid::new_v4();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: tool_id,
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "remote_lookup".to_string(),
                status: ToolItemStatus::Running,
                input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
                output: None,
            })],
        ));

        let rendered = render_session_lines_with_live_shell_output(
            &session,
            &default_theme(),
            80,
            0,
            &HashMap::from([(
                tool_id,
                vec![
                    ShellOutputChunk::Stdout("stdout".to_string()),
                    ShellOutputChunk::Stderr("stderr".to_string()),
                ],
            )]),
        );

        assert!(
            line_texts(&rendered.lines)
                .iter()
                .any(|line| line.contains("stdout"))
        );
        assert!(
            line_texts(&rendered.lines)
                .iter()
                .any(|line| line.contains("stderr"))
        );
    }

    #[test]
    fn restored_shell_result_renders_like_the_persisted_session() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: Uuid::new_v4(),
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".to_string(),
                status: ToolItemStatus::Completed,
                input: r#"{"command":"false","timeout_ms":50}"#.to_string(),
                output: Some(crate::tool::ToolResult::from_execution(
                    crate::agent::tools::shell::shell_execution_result(ShellResult::completed(
                        "hidden",
                        "also hidden",
                        Some(1),
                        None,
                        false,
                        false,
                        false,
                    )),
                    true,
                )),
            })],
        ));

        let persisted_lines = line_texts(&render_session_lines(&session).lines);
        let restored =
            serde_json::from_str::<Session>(&serde_json::to_string(&session).unwrap()).unwrap();
        let restored_lines = line_texts(&render_session_lines(&restored).lines);

        assert_eq!(restored_lines, persisted_lines);
        assert!(
            restored_lines
                .iter()
                .any(|line| line.contains("exit code 1"))
        );
        assert!(!restored_lines.iter().any(|line| line.contains("hidden")));
    }

    #[test]
    fn malformed_shell_result_has_safe_fallback() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: Uuid::new_v4(),
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "shell".to_string(),
                status: ToolItemStatus::Failed,
                input: "not json".to_string(),
                output: (Some("\u{1b}[31mbad result".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)
                }),
            })],
        ));

        let rendered = render_session_lines(&session);
        assert!(
            line_texts(&rendered.lines)
                .iter()
                .any(|line| line.contains("bad result"))
        );
    }

    #[test]
    fn streaming_completed_thinking_items_remain_stable() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![thinking_item(
                "done thinking",
                ReasoningItemStatus::Completed,
            )],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(rendered.stable_line_count, 1);
    }

    #[test]
    fn streaming_running_thinking_items_remain_unstable() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![thinking_item(
                "inspect the live turn",
                ReasoningItemStatus::Running,
            )],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(rendered.stable_line_count, 0);
    }

    #[test]
    fn empty_streaming_response_placeholder_blocks_later_stable_cards() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: String::new(),
                }),
                Item::Tool(ToolItem {
                    format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,
                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "bash".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "ls".to_string(),
                    output: None,
                }),
            ],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(rendered.stable_line_count, 0);
    }

    #[test]
    fn item_card_headers_contain_kind_summary_and_badge_text() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Shell,
                title: "shell".to_string(),
                summary: Some("cargo test".to_string()),
                badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
                body: Vec::new(),
            })],
        };
        let theme = default_theme();

        let lines = render_blocks_to_lines(&blocks, &theme, 40);

        assert_eq!(trimmed_line_texts(&lines), ["⏺ shell(cargo test)"]);
        assert_eq!(lines[0].to_string().chars().count(), 40);
        assert_eq!(line_background(&lines[0]), None);
        assert_eq!(first_span_style(&lines[0]), theme.badge_ok);
    }

    #[test]
    fn item_card_bodies_are_indented() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Read,
                title: "read".to_string(),
                summary: Some("src/ui/theme.rs".to_string()),
                badge: None,
                body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "line one\nline two".to_string(),
                })],
            })],
        };

        let theme = default_theme();
        let lines = render_blocks_to_lines(&blocks, &theme, 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            ["⏺ read(src/ui/theme.rs)", "  - line one", "    line two"]
        );
        assert_eq!(lines[0].to_string().chars().count(), 40);
        assert_eq!(lines[1].to_string().chars().count(), 40);
        assert_eq!(line_background(&lines[1]), None);
    }

    #[test]
    fn multiline_tool_input_uses_first_line_header_preview() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Shell,
                title: "shell".to_string(),
                summary: Some("cargo test\n--all-features".to_string()),
                badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
                body: vec![RenderedContentBlock::Pre(PreBlock {
                    lines: vec![RenderedPreLine {
                        text: "cargo test".to_string(),
                        kind: RenderedPreLineKind::Context,
                    }],
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(trimmed_line_texts(&lines)[0], "⏺ shell(cargo test)");
        assert!(!line_texts(&lines)[0].contains('\n'));
    }

    #[test]
    fn answer_blocks_render_as_plain_prose() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "done\nnext".to_string(),
                })],
            })],
        };
        let theme = default_theme();

        let lines = render_blocks_to_lines(&blocks, &theme, 20);

        assert_eq!(trimmed_line_texts(&lines), ["⏺ done", "  next"]);
        assert_eq!(lines[0].to_string().chars().count(), 20);
        assert_eq!(line_background(&lines[0]), None);
    }

    #[test]
    fn pre_blocks_preserve_line_order() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Read,
                title: "read".to_string(),
                summary: None,
                badge: None,
                body: vec![RenderedContentBlock::Pre(PreBlock {
                    lines: vec![
                        RenderedPreLine {
                            text: "first".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "second".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                    ],
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);

        assert_eq!(
            trimmed_line_texts(&lines),
            ["⏺ read", "  - first", "    second"]
        );
    }

    #[test]
    fn diff_add_and_delete_lines_receive_expected_styles() {
        let theme = default_theme();
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Edit,
                title: "edit".to_string(),
                summary: None,
                badge: Some(BadgeRender::new("completed", BadgeTone::Edit)),
                body: vec![RenderedContentBlock::Pre(PreBlock {
                    lines: vec![
                        RenderedPreLine {
                            text: "+added".to_string(),
                            kind: RenderedPreLineKind::Add,
                        },
                        RenderedPreLine {
                            text: "-removed".to_string(),
                            kind: RenderedPreLineKind::Delete,
                        },
                        RenderedPreLine {
                            text: " context".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                    ],
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &theme, 20);

        assert_eq!(first_span_style(&lines[1]), theme.diff_add);
        assert_eq!(first_span_style(&lines[2]), theme.diff_delete);
    }

    #[test]
    fn rendered_output_strips_or_neutralizes_terminal_control_characters() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "safe\u{1b}[31munsafe".to_string(),
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);

        assert_eq!(trimmed_line_texts(&lines), ["⏺ safeunsafe"]);
    }

    #[test]
    fn thinking_history_renders_plus_marker_and_title() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "+ Thought: inspect the scrollback model".to_string(),
                summary: None,
                badge: None,
                body: Vec::new(),
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            ["+ Thought: inspect the scrollback model"]
        );
    }

    #[test]
    fn tool_bodies_longer_than_five_lines_render_hidden_line_marker() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Shell,
                title: "shell".to_string(),
                summary: Some("cargo test".to_string()),
                badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
                body: vec![RenderedContentBlock::Pre(PreBlock {
                    lines: vec![
                        RenderedPreLine {
                            text: "one".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "two".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "three".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "four".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "five".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "six".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                    ],
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            [
                "⏺ shell(cargo test)",
                "  - one",
                "    two",
                "    three",
                "    four",
                "    five",
                "    ... 1 lines hidden",
            ]
        );
    }

    #[test]
    fn thinking_history_wraps_long_title() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "+ Thought: a very long thought summary that exceeds the line width"
                    .to_string(),
                summary: None,
                badge: None,
                body: Vec::new(),
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            [
                "+ Thought: a very long thought summary",
                "that exceeds the line width",
            ]
        );
    }

    #[test]
    fn user_blocks_and_answer_blocks_do_not_truncate() {
        let blocks = RenderedBlocks {
            blocks: vec![
                RenderBlock::UserBlock(UserBlock {
                    text: "one\ntwo\nthree\nfour\nfive\nsix".to_string(),
                }),
                RenderBlock::AnswerBlock(AnswerBlock {
                    blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                        text: "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta".to_string(),
                    })],
                }),
            ],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);
        let texts = trimmed_line_texts(&lines);

        assert!(texts.iter().any(|line| line.starts_with("> six")));
        assert!(texts.iter().any(|line| line.starts_with("  zeta")));
        assert!(!texts.iter().any(|line| line.contains("lines hidden")));
    }

    #[test]
    fn representative_session_renders_user_cards_and_answer_in_order() {
        let mut session = Session::default();
        session.turns.push(user_turn(
            Uuid::new_v4(),
            "Fix the failing auth tests and explain what changed.",
        ));
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![
                Item::Reasoning(ReasoningItem::new(
                    "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                    ReasoningItemStatus::Completed,
                )),
                Item::Tool(ToolItem {
                                        format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "bash".to_string(),
                    status: ToolItemStatus::Failed,
                    input: "pnpm test auth".to_string(),
                    output: (Some("FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)),
                }),
                Item::Tool(ToolItem {
                                        format: crate::agent::types::ToolRecordFormat::V1,
                    canonical_arguments: None,
                    approval: None,
                    source_sha256: None,                    id: Uuid::new_v4(),
                    provider_item_id: None,
                    call_id: None,
                    name: "apply_patch".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "session guard".to_string(),
                    output: (Some("- reject before optional auth\n+ allow optional auth routes\n context line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)),
                }),
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: "Fixed. Optional-session routes no longer reject requests before checking auth.".to_string(),
                }),
            ],
        ));

        let theme = default_theme();
        let rendered = render_session_lines_with_style(&session, &theme, 60);
        let texts = trimmed_line_texts(&rendered.lines);

        assert!(texts[0].starts_with("> Fix the failing auth tests and explain what changed."));
        assert_eq!(texts[1], "");
        assert_eq!(texts[2], "+ Thought: inspect session guards");
        assert_eq!(texts[3], "check middleware");
        assert_eq!(texts[4], "trace optional auth");
        assert_eq!(texts[5], "review route wiring");
        assert_eq!(texts[6], "compare test expectations");
        assert_eq!(texts[7], "confirm failure mode");
        assert_eq!(texts[8], "plan fix");
        assert_eq!(texts[9], "");
        assert_eq!(texts[10], "⏺ shell(pnpm test auth)");
        assert_eq!(texts[11], "  - pnpm test auth");
        assert_eq!(texts[16], "    ... 2 lines hidden");
        assert_eq!(texts[17], "");
        assert_eq!(texts[18], "⏺ edit(session guard)");
        assert_eq!(texts[19], "  - session guard");
        assert_eq!(texts[20], "    - reject before optional auth");
        assert_eq!(texts[21], "    + allow optional auth routes");
        assert_eq!(texts[23], "");
        assert!(
            texts[24].starts_with("⏺ Fixed. Optional-session routes no longer reject requests")
        );
        assert!(texts[25].ends_with("checking auth."));
        assert_eq!(line_background(&rendered.lines[20]), None);
        assert_eq!(first_span_style(&rendered.lines[20]), theme.diff_delete);
        assert_eq!(first_span_style(&rendered.lines[21]), theme.diff_add);
    }
    fn question_history(result: Result<serde_json::Value, crate::tool::ToolError>) -> Session {
        let common = crate::tool::ToolResult::from_execution(
            result.map(|data| crate::tool::ToolOutput {
                data: Some(Box::new(data)),
                ..Default::default()
            }),
            true,
        );
        let status = match common.status {
            crate::tool::ToolStatus::Completed => ToolItemStatus::Completed,
            crate::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
            _ => ToolItemStatus::Failed,
        };
        let input = serde_json::json!({"questions": [
            {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]},
            {"id":"b", "question":"Which café?", "options":[{"label":"Near"}]},
            {"id":"c", "question":"When?", "options":[{"label":"Now"}]}
        ]})
        .to_string();
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                id: Uuid::new_v4(),
                source_sha256: None,
                provider_item_id: None,
                call_id: None,
                name: "question".into(),
                input,
                status,
                output: Some(common),
            })],
        ));
        session
    }

    #[test]
    fn question_history_replays_structured_answers_without_registration() {
        let session = question_history(Ok(serde_json::json!({"outcome":"answered", "answers": {
            "a":{"kind":"option", "option_index":0, "label":"Rust", "note":"Use existing code"},
            "b":{"kind":"none", "note":"café\u{1b}[31m outside"}, "c":{"kind":"skipped"}
        }})));
        let restored: Session =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        let text = line_texts(&render_session_lines(&restored).lines).join("\n");
        for expected in [
            "Which language?",
            "Rust",
            "Use existing code",
            "None of the above",
            "café outside",
            "Skipped",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(!text.contains("option_index"));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn legacy_question_history_keeps_text_above_new_limits() {
        let mut session = question_history(Ok(serde_json::json!({"outcome":"declined"})));
        let Turn::Assistant(turn) = &mut session.turns[0] else {
            panic!()
        };
        let Item::Tool(tool) = &mut turn.items[0] else {
            panic!()
        };
        let mut input: serde_json::Value = serde_json::from_str(&tool.input).unwrap();
        input["questions"][0]["question"] =
            serde_json::json!(format!("{} legacy tail", "x".repeat(2_001)));
        tool.input = input.to_string();
        let body = question_body(tool).unwrap();
        let RenderedContentBlock::Pre(block) = &body[0] else {
            panic!()
        };
        assert!(block.lines[0].text.ends_with("legacy tail"));
    }

    #[test]
    fn question_history_distinguishes_dismissal_interruption_and_failure() {
        for (result, expected) in [
            (
                Ok(serde_json::json!({"outcome":"declined"})),
                "Questionnaire dismissed",
            ),
            (Err(crate::tool::ToolError::cancelled()), "interrupted"),
            (
                Err(crate::tool::ToolError::failure("closed", "UI unavailable")),
                "UI unavailable",
            ),
        ] {
            let session = question_history(result);
            let text = line_texts(&render_session_lines(&session).lines).join("\n");
            assert!(text.contains(expected), "{text}");
            assert!(text.contains("Which language?"));
            assert!(!text.contains("Use existing code"));
        }
    }

    #[test]
    fn question_history_preserves_generic_fallback_for_unknown_results() {
        let session = question_history(Ok(serde_json::json!({"future":"unknown result"})));
        let text = line_texts(&render_session_lines(&session).lines).join("\n");
        assert!(text.contains("unknown result"));
    }
}
