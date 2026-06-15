use crate::agent::types::{
    ContentBlock, Item, Session, ToolItemStatus, Turn, TurnStatus, UserTurn,
};
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::theme::UiTheme;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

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
    Shell,
    Search,
    Read,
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
        } else if normalized.starts_with("edit")
            || normalized.starts_with("write")
            || normalized.starts_with("apply_patch")
        {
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
            ToolItemStatus::Running => Self::new("running", BadgeTone::Info),
            ToolItemStatus::Completed => Self::new("completed", BadgeTone::Ok),
            ToolItemStatus::Failed => Self::new("failed", BadgeTone::Bad),
        }
    }
}

#[cfg(test)]
pub(crate) fn project_session_blocks(session: &Session) -> RenderedBlocks {
    let mut blocks = Vec::new();

    for turn in &session.turns {
        blocks.extend(project_turn_blocks(turn));
    }

    RenderedBlocks { blocks }
}

#[cfg(test)]
fn project_turn_blocks(turn: &Turn) -> Vec<RenderBlock> {
    match turn {
        Turn::User(user) => {
            let text = user_turn_text(user);
            if text.is_empty() {
                Vec::new()
            } else {
                vec![RenderBlock::UserBlock(UserBlock { text })]
            }
        }
        Turn::Assistant(assistant) => assistant
            .items
            .iter()
            .filter_map(project_assistant_item_block)
            .collect(),
        Turn::Summary(_) => Vec::new(),
    }
}

fn project_assistant_item_block(item: &Item) -> Option<RenderBlock> {
    match item {
        Item::Response(response) => {
            if response.text.is_empty() {
                return None;
            }
            Some(RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: response.text.clone(),
                })],
            }))
        }
        Item::Thinking(thinking) => {
            if thinking.text.is_empty() {
                return None;
            }
            Some(RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "thinking".to_string(),
                summary: None,
                badge: None,
                body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: thinking.text.clone(),
                })],
            }))
        }
        Item::Tool(tool) => {
            let kind = ItemKind::from_tool_name(&tool.name);
            let mut body = Vec::new();
            if !tool.input.is_empty() {
                body.push(RenderedContentBlock::Pre(pre_block(&tool.input)));
            }
            if let Some(output) = tool.output.as_deref().filter(|output| !output.is_empty()) {
                body.push(RenderedContentBlock::Pre(pre_block(output)));
            }

            Some(RenderBlock::ItemCard(ItemCard {
                kind,
                title: tool_title(&tool.name, kind),
                summary: (!tool.input.is_empty()).then(|| tool.input.clone()),
                badge: Some(BadgeRender::from_status(tool.status)),
                body,
            }))
        }
    }
}

fn tool_title(name: &str, kind: ItemKind) -> String {
    match kind {
        ItemKind::Thinking => "thinking".to_string(),
        ItemKind::Shell => "shell".to_string(),
        ItemKind::Search => "search".to_string(),
        ItemKind::Read => "read".to_string(),
        ItemKind::Edit => "edit".to_string(),
        ItemKind::Web => "web".to_string(),
        ItemKind::Docs => "docs".to_string(),
        ItemKind::Git => "git".to_string(),
        ItemKind::Permission => "permission".to_string(),
        ItemKind::Error => "error".to_string(),
        ItemKind::Unknown => name.to_string(),
    }
}

fn pre_block(text: &str) -> PreBlock {
    PreBlock {
        lines: text
            .split('\n')
            .map(|line| RenderedPreLine {
                text: line.to_string(),
                kind: RenderedPreLineKind::from_line(line),
            })
            .collect(),
    }
}

impl RenderedPreLineKind {
    fn from_line(line: &str) -> Self {
        if line.starts_with('+') {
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
    let content_width = content_width(width, indent.chars().count());
    let mut lines = Vec::new();

    for logical_line in split_and_wrap_lines(&user.text, content_width) {
        let padding = if width == 0 {
            String::new()
        } else {
            let visible_width = indent.chars().count() + logical_line.chars().count();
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
    let mut lines = Vec::new();
    let mut header = vec![Span::styled(
        format!(" > {}", sanitize_terminal_text(&card.title)),
        item_kind_style(card.kind, theme),
    )];

    if let Some(summary) = &card.summary {
        let summary = sanitize_terminal_text(summary);
        if !summary.is_empty() {
            header.push(Span::styled(format!(" {summary}"), theme.item_card_body));
        }
    }

    if let Some(badge) = &card.badge {
        header.push(Span::styled(
            format!(" {}", sanitize_terminal_text(&badge.text)),
            badge_style(badge.tone, theme),
        ));
    }

    let mut header_line = Line::from(header).style(theme.assistant_block);
    pad_line_to_width(&mut header_line, width, theme.item_card_body);
    lines.push(header_line);

    let mut body_lines = Vec::new();
    for block in &card.body {
        body_lines.extend(render_content_block(block, theme, width, "  "));
    }

    if body_lines.len() > 5 {
        let hidden_line_count = body_lines.len() - 5;
        body_lines.truncate(5);
        body_lines.push(Line::from(Span::styled(
            format!("  ... {hidden_line_count} lines hidden"),
            theme.muted,
        )));
    }

    for line in &mut body_lines {
        line.style = theme.assistant_block;
        pad_line_to_width(line, width, theme.item_card_body);
    }

    lines.extend(body_lines);

    lines
}

fn render_answer_block(answer: &AnswerBlock, theme: &UiTheme, width: u16) -> Vec<RenderedLine> {
    let mut lines = Vec::new();

    for block in &answer.blocks {
        lines.extend(render_content_block(block, theme, width, " "));
    }

    for line in &mut lines {
        line.style = theme.assistant_block;
        for span in &mut line.spans {
            span.style = theme.answer_text;
        }
        pad_line_to_width(line, width, theme.answer_text);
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

    let visible_width = line.to_string().chars().count();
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
    indent: &str,
) -> Vec<RenderedLine> {
    let available_width = content_width(usize::from(width), indent.chars().count());

    match block {
        RenderedContentBlock::Paragraph(paragraph) => {
            split_and_wrap_lines(&paragraph.text, available_width)
                .into_iter()
                .map(|line| {
                    Line::from(Span::styled(
                        format!("{indent}{line}"),
                        theme.item_card_body,
                    ))
                })
                .collect()
        }
        RenderedContentBlock::Pre(pre) => pre
            .lines
            .iter()
            .flat_map(|line| {
                let style = match line.kind {
                    RenderedPreLineKind::Add => theme.diff_add,
                    RenderedPreLineKind::Delete => theme.diff_delete,
                    RenderedPreLineKind::Context => theme.pre_text,
                };

                split_and_wrap_lines(&line.text, available_width)
                    .into_iter()
                    .map(move |wrapped| {
                        Line::from(Span::styled(format!("{indent}{wrapped}"), style))
                    })
            })
            .collect(),
    }
}

fn split_and_wrap_lines(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let sanitized = sanitize_terminal_text(text);
    let mut lines = Vec::new();

    for logical_line in sanitized.split('\n') {
        if logical_line.is_empty() {
            lines.push(String::new());
            continue;
        }

        let chars: Vec<char> = logical_line.chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let end = start.saturating_add(width).min(chars.len());
            lines.push(chars[start..end].iter().collect());
            start = end;
        }
    }

    lines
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
        ItemKind::Shell => theme.shell_accent,
        ItemKind::Search => theme.search_accent,
        ItemKind::Read => theme.read_accent,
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

pub(crate) fn render_session_lines_with_style(
    session: &Session,
    theme: &UiTheme,
    width: u16,
) -> RenderedSession {
    let mut rendered = RenderedSession::default();
    let mut stable_prefix_open = true;

    for turn in &session.turns {
        match turn {
            Turn::User(user) => {
                let text = user_turn_text(user);
                if text.is_empty() {
                    continue;
                }

                let lines = render_blocks_to_lines(
                    &RenderedBlocks {
                        blocks: vec![RenderBlock::UserBlock(UserBlock { text })],
                    },
                    theme,
                    width,
                );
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
                let mut turn_started = false;
                for item in &assistant.items {
                    let Some(block) = project_assistant_item_block(item) else {
                        if assistant.status == TurnStatus::Streaming
                            && matches!(item, Item::Response(_))
                        {
                            stable_prefix_open = false;
                        }
                        continue;
                    };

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

                    let turn_separator_count = if !turn_started && !rendered.lines.is_empty() {
                        1
                    } else {
                        0
                    };
                    let assistant_padding_count = 1;
                    let mut lines = prepend_blank_lines(
                        lines,
                        assistant_padding_count,
                        theme.assistant_block,
                        width,
                    );
                    lines =
                        prepend_blank_lines(lines, turn_separator_count, Style::default(), width);

                    match (assistant.status, item) {
                        (TurnStatus::Finalized | TurnStatus::Interrupted, _) => {
                            let stable_until = if stable_prefix_open {
                                Some(rendered.lines.len() + lines.len())
                            } else {
                                None
                            };
                            push_rendered_lines(&mut rendered, lines, stable_until);
                        }
                        (TurnStatus::Streaming, Item::Response(response)) => {
                            if response.text.is_empty() {
                                stable_prefix_open = false;
                                continue;
                            }

                            let stable_line_count = if stable_prefix_open {
                                turn_separator_count
                                    + assistant_padding_count
                                    + streaming_stable_response_line_count(&response.text, width)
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
                        }
                        (TurnStatus::Streaming, _) => {
                            let stable_until = if stable_prefix_open {
                                Some(rendered.lines.len() + lines.len())
                            } else {
                                None
                            };
                            push_rendered_lines(&mut rendered, lines, stable_until);
                        }
                    }

                    turn_started = true;
                }

                if turn_started {
                    let stable_until = if stable_prefix_open {
                        Some(rendered.lines.len() + 1)
                    } else {
                        None
                    };
                    push_rendered_lines(
                        &mut rendered,
                        vec![blank_line(theme.assistant_block, width)],
                        stable_until,
                    );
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
    split_and_wrap_lines(&stable_prefix, content_width(usize::from(width), 0)).len()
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
    let target_visible_start = rendered.lines.len().saturating_sub(stream_height);
    let commit_until = rendered.stable_line_count.min(target_visible_start);
    let next_committed_line_count = committed_line_count.max(commit_until);

    let newly_committed_start = committed_line_count.min(rendered.lines.len());
    let newly_committed_end = next_committed_line_count.min(rendered.lines.len());
    let newly_committed = if newly_committed_start < newly_committed_end {
        rendered.lines[newly_committed_start..newly_committed_end].to_vec()
    } else {
        Vec::new()
    };

    let visible_start = next_committed_line_count.min(rendered.lines.len());
    let mut visible_tail = rendered.lines[visible_start..].to_vec();
    if visible_tail.len() > stream_height {
        let start = visible_tail.len() - stream_height;
        let omitted_until = visible_start + start;
        if omitted_until <= rendered.stable_line_count {
            visible_tail = visible_tail[start..].to_vec();
        }
    }

    LineCommitPlan {
        newly_committed,
        next_committed_line_count,
        visible_tail,
    }
}

fn user_turn_text(user: &UserTurn) -> String {
    user.content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.as_str(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{
        AssistantTurn, Item, ResponseItem, SummaryTurn, ThinkingItem, ToolItem, ToolItemStatus,
        TurnId,
    };
    use crate::ui::theme::default_theme;
    use uuid::Uuid;

    fn user_turn(id: TurnId, text: &str) -> Turn {
        Turn::User(UserTurn {
            id,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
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
            id: Uuid::new_v4(),
            items,
            status,
        })
    }

    fn summary_turn(text: &str) -> Turn {
        Turn::Summary(SummaryTurn {
            id: Uuid::new_v4(),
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
    fn finalized_user_and_assistant_turns_render_as_stable_lines() {
        let mut session = Session::default();
        session.turns.push(user_turn(Uuid::new_v4(), "hello"));
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["> hello", "", "", " hi", " there", ""]
        );
        assert_eq!(rendered.stable_line_count, 6);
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
            ["", " complete one", " complete two", " partial", ""]
        );
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn rendered_lines_are_sanitized() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["safe\u{1b}[31munsafe"],
        ));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["", " safeunsafe", ""]);
        assert_eq!(rendered.stable_line_count, 3);
    }

    #[test]
    fn commit_plan_keeps_newest_tail_visible_and_commits_stable_overflow() {
        let mut session = Session::default();
        session.turns.push(assistant_turn(
            TurnStatus::Finalized,
            &["one\ntwo\nthree\nfour"],
        ));
        let rendered = render_session_lines(&session);

        let plan = plan_line_commit(&rendered, 0, 2);

        assert_eq!(
            line_texts(&plan.newly_committed),
            ["", " one", " two", " three"]
        );
        assert_eq!(plan.next_committed_line_count, 4);
        assert_eq!(line_texts(&plan.visible_tail), [" four", ""]);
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
    fn commit_plan_does_not_drop_uncommitted_unstable_lines() {
        let rendered = RenderedSession {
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
        assert_eq!(
            line_texts(&plan.visible_tail),
            ["unstable one", "unstable two", "partial"]
        );
    }

    #[test]
    fn interrupted_assistant_turns_are_stable() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

        let rendered = render_session_lines(&session);

        assert_eq!(line_texts(&rendered.lines), ["", " cut off", ""]);
        assert_eq!(rendered.stable_line_count, 3);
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
            [
                "> first",
                "",
                "",
                " stable",
                " partial",
                "",
                "",
                "> follow up"
            ]
        );
        assert_eq!(rendered.stable_line_count, 4);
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
        assert_eq!(line_texts(&plan.visible_tail), ["", "> follow up"]);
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
            [
                "> first",
                "",
                "",
                " stable",
                " partial",
                "",
                "",
                "> follow up"
            ]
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
                "",
                " stable",
                " partial more",
                "",
                "",
                "> follow up",
            ]
        );
    }

    #[test]
    fn multiple_response_items_render_in_order_without_extra_separator() {
        let mut session = Session::default();
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["hello", " world"]));

        let rendered = render_session_lines(&session);

        assert_eq!(
            line_texts(&rendered.lines),
            ["", " hello", "", "  world", ""]
        );
        assert_eq!(rendered.stable_line_count, 5);
    }

    #[test]
    fn tool_name_mapping_covers_known_and_unknown_prefixes() {
        assert_eq!(ItemKind::from_tool_name("bash"), ItemKind::Shell);
        assert_eq!(ItemKind::from_tool_name("search-files"), ItemKind::Search);
        assert_eq!(ItemKind::from_tool_name("read_text_file"), ItemKind::Read);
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
            vec![
                RenderBlock::AnswerBlock(AnswerBlock {
                    blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                        text: "first".to_string(),
                    })],
                }),
                RenderBlock::AnswerBlock(AnswerBlock {
                    blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                        text: "second".to_string(),
                    })],
                }),
            ]
        );
    }

    #[test]
    fn thinking_items_produce_thinking_item_cards() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Thinking(ThinkingItem {
                id: Uuid::new_v4(),
                text: "inspect the scrollback model".to_string(),
            })],
        ));

        let projected = project_session_blocks(&session);

        assert_eq!(
            projected.blocks,
            vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "thinking".to_string(),
                summary: None,
                badge: None,
                body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "inspect the scrollback model".to_string(),
                })],
            })]
        );
    }

    #[test]
    fn tool_items_produce_item_cards_with_input_and_output_content() {
        let mut session = Session::default();
        session.turns.push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(ToolItem {
                id: Uuid::new_v4(),
                name: "bash".to_string(),
                status: ToolItemStatus::Completed,
                input: "cargo test".to_string(),
                output: Some("ok\n+passed".to_string()),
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
                                kind: RenderedPreLineKind::Add,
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
                Item::Thinking(ThinkingItem {
                    id: Uuid::new_v4(),
                    text: "first".to_string(),
                }),
                Item::Tool(ToolItem {
                    id: Uuid::new_v4(),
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
        assert_eq!(line_texts(&answer_lines), [" 12345678 ", " 9        "]);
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

        assert_eq!(
            trimmed_line_texts(&lines),
            [" > shell cargo test completed"]
        );
        assert_eq!(lines[0].to_string().chars().count(), 40);
        assert_eq!(line_background(&lines[0]), theme.assistant_block.bg);
        assert_eq!(first_span_style(&lines[0]), theme.shell_accent);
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
            [" > read src/ui/theme.rs", "  line one", "  line two"]
        );
        assert_eq!(lines[0].to_string().chars().count(), 40);
        assert_eq!(lines[1].to_string().chars().count(), 40);
        assert_eq!(line_background(&lines[1]), theme.assistant_block.bg);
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

        assert_eq!(trimmed_line_texts(&lines), [" done", " next"]);
        assert_eq!(lines[0].to_string().chars().count(), 20);
        assert_eq!(line_background(&lines[0]), theme.assistant_block.bg);
        assert_eq!(first_span_style(&lines[0]), theme.answer_text);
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
            [" > read", "  first", "  second"]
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

        assert_eq!(trimmed_line_texts(&lines), [" safeunsafe"]);
    }

    #[test]
    fn thinking_bodies_longer_than_five_lines_render_hidden_line_marker() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "thinking".to_string(),
                summary: None,
                badge: None,
                body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "one\ntwo\nthree\nfour\nfive\nsix\nseven".to_string(),
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            [
                " > thinking",
                "  one",
                "  two",
                "  three",
                "  four",
                "  five",
                "  ... 2 lines hidden",
            ]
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
                " > shell cargo test completed",
                "  one",
                "  two",
                "  three",
                "  four",
                "  five",
                "  ... 1 lines hidden",
            ]
        );
    }

    #[test]
    fn five_line_bodies_do_not_show_hidden_marker() {
        let blocks = RenderedBlocks {
            blocks: vec![RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Thinking,
                title: "thinking".to_string(),
                summary: None,
                badge: None,
                body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "one\ntwo\nthree\nfour\nfive".to_string(),
                })],
            })],
        };

        let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

        assert_eq!(
            trimmed_line_texts(&lines),
            [
                " > thinking",
                "  one",
                "  two",
                "  three",
                "  four",
                "  five",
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
        assert!(texts.iter().any(|line| line.starts_with(" zeta")));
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
                Item::Thinking(ThinkingItem {
                    id: Uuid::new_v4(),
                    text: "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix".to_string(),
                }),
                Item::Tool(ToolItem {
                    id: Uuid::new_v4(),
                    name: "bash".to_string(),
                    status: ToolItemStatus::Failed,
                    input: "pnpm test auth".to_string(),
                    output: Some("FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string()),
                }),
                Item::Tool(ToolItem {
                    id: Uuid::new_v4(),
                    name: "apply_patch".to_string(),
                    status: ToolItemStatus::Completed,
                    input: "session guard".to_string(),
                    output: Some("- reject before optional auth\n+ allow optional auth routes\n context line".to_string()),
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
        assert_eq!(texts[2], "");
        assert_eq!(texts[3], " > thinking");
        assert_eq!(texts[9], "  ... 2 lines hidden");
        assert_eq!(texts[10], "");
        assert_eq!(texts[11], " > shell pnpm test auth failed");
        assert_eq!(texts[17], "  ... 2 lines hidden");
        assert_eq!(texts[18], "");
        assert_eq!(texts[19], " > edit session guard completed");
        assert_eq!(texts[20], "  session guard");
        assert_eq!(texts[21], "  - reject before optional auth");
        assert_eq!(texts[22], "  + allow optional auth routes");
        assert_eq!(texts[24], "");
        assert!(texts[25].starts_with(" Fixed. Optional-session routes no longer reject requests"));
        assert!(texts[26].ends_with("checking auth."));
        assert_eq!(texts[27], "");
        assert_eq!(
            line_background(&rendered.lines[21]),
            theme.assistant_block.bg
        );
        assert_eq!(first_span_style(&rendered.lines[21]), theme.diff_delete);
        assert_eq!(first_span_style(&rendered.lines[22]), theme.diff_add);
    }
}
