//! Context body. A wrapped row keeps one identity for keyboard focus and mouse hits.
use crate::footer::format_tokens;
use crate::text::{one_line, wrap_words};
use crate::theme::UiTheme;
use miso_core::skills::SkillSource;
use miso_core::types::{ContextBreakdown, ContextItem, ContextKind, MessageKind, SessionUsage};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::collections::{BTreeMap, BTreeSet};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Builtin,
    Mcp,
    Agents,
    Instructions,
    Skills,
    Messages,
    Server(String),
    Project(String),
    User,
    Repository(Option<String>),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowId {
    Group(Group),
    Item(ContextKind, usize),
}

pub struct Row {
    pub line: Line<'static>,
    /// Only detail rows take focus. The header, grid and legend scroll past.
    pub id: Option<RowId>,
}

impl Group {
    fn title(&self) -> String {
        match self {
            Self::Builtin => "Built-in tools".into(),
            Self::Mcp => "MCP tools".into(),
            Self::Agents => "Agent definitions".into(),
            Self::Instructions => "Instruction files".into(),
            Self::Skills => "Skills".into(),
            Self::Messages => "Messages".into(),
            Self::Server(server) => one_line(server),
            Self::Project(dir) => format!("Project · {}", one_line(dir)),
            Self::User => "User".into(),
            Self::Repository(repo) => repo.as_deref().map_or_else(|| "Local".into(), one_line),
        }
    }

    fn unit(&self) -> &'static str {
        match self {
            Self::Builtin | Self::Mcp | Self::Server(_) => "tool",
            Self::Agents => "agent",
            Self::Instructions => "file",
            Self::Skills | Self::Project(_) | Self::User | Self::Repository(_) => "skill",
            Self::Messages => "message",
        }
    }

    fn child(&self, kind: &ContextKind) -> Option<Self> {
        match (self, kind) {
            (Self::Mcp, ContextKind::Mcp { server, .. }) => Some(Self::Server(server.clone())),
            (
                Self::Skills,
                ContextKind::Skill {
                    source: SkillSource::Project(dir),
                    ..
                },
            ) => Some(Self::Project(dir.clone())),
            (
                Self::Skills,
                ContextKind::Skill {
                    source: SkillSource::User(_),
                    ..
                },
            ) => Some(Self::User),
            (
                Self::User,
                ContextKind::Skill {
                    source: SkillSource::User(repo),
                    ..
                },
            ) => Some(Self::Repository(repo.clone())),
            _ => None,
        }
    }
}

fn leaf(kind: &ContextKind) -> String {
    match kind {
        ContextKind::Builtin(name)
        | ContextKind::Mcp { tool: name, .. }
        | ContextKind::Agent(name)
        | ContextKind::Instruction(name)
        | ContextKind::Skill { name, .. } => one_line(name),
        ContextKind::Message(role) => match role {
            MessageKind::User => "User",
            MessageKind::Assistant => "Assistant",
            MessageKind::Reasoning => "Reasoning",
            MessageKind::ToolCall => "Tool call",
            MessageKind::ToolOutput => "Tool output",
            MessageKind::Stopped => "Stopped",
            MessageKind::Checklist => "Checklist",
            MessageKind::Output => "Model output",
        }
        .into(),
        ContextKind::SystemPrompt => "System prompt".into(),
        ContextKind::Other => "Other".into(),
    }
}

fn estimate(tokens: u64) -> String {
    format!("~{}", format_tokens(tokens))
}

/// Render one physical row per line at the available body width.
pub fn lines(
    usage: &SessionUsage,
    breakdown: Option<&ContextBreakdown>,
    expanded: &BTreeSet<Group>,
    theme: &UiTheme,
    width: u16,
) -> Vec<Row> {
    let mut body = Body {
        rows: Vec::new(),
        width: usize::from(width),
        expanded,
    };
    if width == 0 {
        return body.rows;
    }
    let Some(fill) = usage.last_call else {
        body.text("Waiting for model usage.", theme.secondary);
        return body.rows;
    };
    let used = format_tokens(fill.used);
    let percent = usage.context_percent();
    let summary = match (percent, fill.window) {
        (Some(pct), Some(limit)) => format!("{used} / {} · {pct}%", format_tokens(limit)),
        _ => format!("{used} used · capacity unknown"),
    };
    let Some(report) = breakdown.filter(|r| r.fill == fill) else {
        body.text(&summary, theme.primary_bold);
        body.text(
            "Detailed breakdown available after the next model call.",
            theme.secondary,
        );
        return body.rows;
    };
    body.pair(
        one_line(&report.model.to_string()),
        summary,
        theme.primary_bold,
        None,
    );
    body.blank();
    let mut groups = BTreeMap::new();
    let mut system = None;
    let mut other = None;
    for item in &report.items {
        let group = match item.kind {
            ContextKind::SystemPrompt => {
                system = Some(item);
                continue;
            }
            ContextKind::Other => {
                other = Some(item);
                continue;
            }
            ContextKind::Builtin(_) => Group::Builtin,
            ContextKind::Mcp { .. } => Group::Mcp,
            ContextKind::Agent(_) => Group::Agents,
            ContextKind::Instruction(_) => Group::Instructions,
            ContextKind::Skill { .. } => Group::Skills,
            ContextKind::Message(_) => Group::Messages,
        };
        groups.entry(group).or_insert_with(Vec::new).push(item);
    }
    let mut legend = Vec::new();
    if let Some(item) = system {
        legend.push((leaf(&item.kind), item.tokens, theme.accent_bold));
    }
    let colour = |group: &Group| match group {
        Group::Builtin => theme.shell_accent,
        Group::Mcp => theme.web_accent,
        Group::Agents => theme.search_accent,
        Group::Instructions => theme.read_accent,
        Group::Skills => theme.edit_accent,
        Group::Messages => theme.primary,
        _ => theme.secondary,
    };
    for (group, items) in &groups {
        legend.push((group.title(), total(items), colour(group)));
    }
    if let Some(item) = other {
        legend.push((leaf(&item.kind), item.tokens, theme.thinking_accent));
    }
    body.chart(&legend, percent, fill, theme);
    body.blank();
    for (group, items) in groups {
        let style = colour(&group);
        body.group(group, &items, style, 0);
    }
    body.rows
}

fn total(items: &[&ContextItem]) -> u64 {
    items
        .iter()
        .fold(0u64, |sum, item| sum.saturating_add(item.tokens))
}

struct Body<'a> {
    rows: Vec<Row>,
    width: usize,
    expanded: &'a BTreeSet<Group>,
}

impl Body<'_> {
    fn blank(&mut self) {
        self.rows.push(Row {
            line: Line::default(),
            id: None,
        });
    }

    fn text(&mut self, text: &str, style: Style) {
        for row in wrap_words(text, self.width) {
            self.rows.push(Row {
                line: Line::from(Span::styled(row.text, style)),
                id: None,
            });
        }
    }

    fn pair(&mut self, label: String, value: String, style: Style, id: Option<RowId>) {
        let first = self.rows.len();
        let gap = self.width.saturating_sub(label.width() + value.width());
        if gap > 0 {
            self.rows.push(Row {
                line: Line::from(Span::styled(
                    format!("{label}{}{value}", " ".repeat(gap)),
                    style,
                )),
                id,
            });
        } else {
            self.text(&label, style);
            self.text(&value, style);
            for row in &mut self.rows[first..] {
                row.id = id.clone();
            }
        }
    }

    fn group(&mut self, group: Group, items: &[&ContextItem], style: Style, depth: usize) {
        let open = self.expanded.contains(&group);
        let arrow = if open { "▾" } else { "▸" };
        let plural = if items.len() == 1 { "" } else { "s" };
        let indent = "  ".repeat(depth);
        self.pair(
            format!("{indent}{arrow} {}", group.title()),
            format!(
                "{} {}{plural}   {}",
                items.len(),
                group.unit(),
                estimate(total(items))
            ),
            style,
            Some(RowId::Group(group.clone())),
        );
        if !open {
            return;
        }
        let mut children = BTreeMap::new();
        let mut occurrences = std::collections::HashMap::new();
        for item in items {
            if let Some(child) = group.child(&item.kind) {
                children.entry(child).or_insert_with(Vec::new).push(*item);
            } else {
                let mut label = leaf(&item.kind);
                let index = occurrences.entry(label.clone()).or_insert(0);
                *index += 1;
                if matches!(item.kind, ContextKind::Message(_)) {
                    label = format!("{label} {index}");
                }
                self.pair(
                    format!("{indent}  {label}"),
                    estimate(item.tokens),
                    style,
                    Some(RowId::Item(item.kind.clone(), *index)),
                );
            }
        }
        for (child, items) in children {
            self.group(child, &items, style, depth + 1);
        }
    }

    fn chart(
        &mut self,
        legend: &[(String, u64, Style)],
        percent: Option<u8>,
        fill: miso_core::types::ContextFill,
        theme: &UiTheme,
    ) {
        let start = self.rows.len();
        // Round cumulative shares so a tiny category cannot inflate the Status Bar percentage.
        let grid = percent.filter(|_| self.width >= 10).map(|pct| {
            let count = usize::from(pct);
            let mut cells = Vec::with_capacity(100);
            let mut cumulative = 0u128;
            let used = u128::from(fill.used).max(1);
            for (_, tokens, style) in legend {
                cumulative += u128::from(*tokens);
                let end =
                    ((cumulative * count as u128 + used / 2) / used).min(count as u128) as usize;
                cells.resize(end, Span::styled("■", *style));
            }
            cells.resize(100, Span::styled("·", theme.muted));
            cells
        });
        let side = grid.is_some() && self.width >= 48;
        let width = self.width;
        if side {
            self.width -= 14;
        } else if let Some(cells) = &grid {
            for row in cells.chunks(10) {
                self.rows.push(Row {
                    line: Line::from(row.to_vec()),
                    id: None,
                });
            }
            self.blank();
        }
        for (label, tokens, style) in legend {
            self.pair(label.clone(), estimate(*tokens), *style, None);
        }
        if let Some(window) = fill.window.filter(|&n| n > 0) {
            self.pair(
                "Free space".into(),
                format_tokens(window.saturating_sub(fill.used)),
                theme.secondary,
                None,
            );
        }
        if side && let Some(cells) = grid {
            self.width = width;
            for (i, cells) in cells.chunks(10).enumerate() {
                if self.rows.len() == start + i {
                    self.blank();
                }
                let line = &mut self.rows[start + i].line;
                let mut spans = cells.to_vec();
                spans.push(Span::raw("    "));
                spans.append(&mut line.spans);
                line.spans = spans;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::ContextFill;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::widgets::Widget;

    fn sample(used: u64, window: Option<u64>) -> ContextBreakdown {
        ContextBreakdown {
            model: "openai/opus".parse().unwrap(),
            fill: ContextFill { used, window },
            items: vec![
                ContextItem {
                    kind: ContextKind::SystemPrompt,
                    tokens: 1,
                },
                ContextItem {
                    kind: ContextKind::Builtin("shell".into()),
                    tokens: used.saturating_sub(1),
                },
            ],
        }
    }

    fn render(report: &ContextBreakdown, expanded: &[Group], width: u16) -> Vec<Row> {
        let usage = SessionUsage {
            last_call: Some(report.fill),
            ..Default::default()
        };
        let open = expanded.iter().cloned().collect();
        let theme = UiTheme::default();
        let draw = || lines(&usage, Some(report), &open, &theme, width);
        let frame = |rows: &[Row]| {
            let area = Rect::new(0, 0, width, rows.len() as u16);
            let mut buffer = Buffer::empty(area);
            for (y, row) in rows.iter().enumerate() {
                assert!(row.line.width() <= width as usize, "{}", row.line);
                (&row.line).render(Rect::new(0, y as u16, width, 1), &mut buffer);
            }
            buffer
        };
        let rows = draw();
        assert_eq!(frame(&rows), frame(&draw()));
        rows
    }

    fn body(rows: &[Row]) -> String {
        rows.iter()
            .map(|r| r.line.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn context_grid_follows_status_bar_and_keeps_small_categories_in_the_legend() {
        for (used, cells, free) in [(0, 0, 200), (71, 35, 129), (200, 100, 0), (210, 100, 0)] {
            let mut report = sample(used, Some(200));
            if used == 0 {
                report.items[0].tokens = 0;
            }
            let rows = render(&report, &[], 60);
            let text = body(&rows);
            assert!(text.contains("openai/opus") && text.contains(&format!("{cells}%")));
            assert!(
                text.lines()
                    .any(|s| s.contains("Free space") && s.ends_with(&free.to_string()))
            );
            let grid: String = text
                .lines()
                .filter(|s| s.starts_with(['■', '·']))
                .map(|s| s.chars().take(10).collect::<String>())
                .collect();
            assert_eq!(grid.matches('■').count(), cells);
            assert_eq!(grid.matches('·').count(), 100 - cells);
            assert!(text.contains("System prompt"));
            if used == 71 {
                let colour = UiTheme::default().shell_accent.fg;
                for label in ["■", "Built-in tools", "▸ Built-in tools"] {
                    assert!(
                        rows.iter()
                            .flat_map(|r| &r.line.spans)
                            .any(|s| s.content.contains(label) && s.style.fg == colour)
                    );
                }
            }
        }
    }

    #[test]
    fn context_replay_and_unknown_limits_preserve_the_counts() {
        let mut usage = SessionUsage::default();
        let draw = |usage: &SessionUsage| {
            body(&lines(
                usage,
                None,
                &BTreeSet::new(),
                &UiTheme::default(),
                60,
            ))
        };
        assert!(draw(&usage).contains("Waiting for model usage."));
        usage.last_call = Some(ContextFill {
            used: 44,
            window: Some(100),
        });
        let text = draw(&usage);
        assert!(
            text.contains("44%")
                && text.contains("Detailed breakdown available after the next model call.")
        );
        for window in [Some(0), None] {
            let text = body(&render(&sample(44, window), &[], 30));
            assert!(text.contains("44") && text.contains("unknown") && text.contains("~43"));
            assert!(!text.contains('■') && !text.contains('%'));
        }
    }

    #[test]
    fn context_folded_totals_and_wrapped_leaves_use_their_own_targets() {
        let mut report = sample(222, Some(1000));
        report.items.clear();
        let mut add = |kind| report.items.push(ContextItem { kind, tokens: 37 });
        for server in ["docs", "logs"] {
            add(ContextKind::Mcp {
                server: server.into(),
                tool: "read-a-very-long-identifier".into(),
            });
        }
        for source in [
            SkillSource::User(None),
            SkillSource::User(Some("org/repo".into())),
            SkillSource::Project("miso".into()),
        ] {
            add(ContextKind::Skill {
                name: "review".into(),
                source,
            });
        }
        add(ContextKind::Message(MessageKind::ToolCall));
        let folded = render(&report, &[], 60);
        let text = body(&folded);
        assert!(
            text.lines()
                .any(|s| s.contains("▸ MCP tools") && s.contains("2 tools") && s.ends_with("~74"))
        );
        assert!(
            text.lines()
                .any(|s| s.contains("▸ Skills") && s.contains("3 skills") && s.ends_with("~111"))
        );
        assert!(!text.contains("docs") && !text.contains("review"));
        let mut open = Vec::new();
        for _ in 0..3 {
            let rows = render(&report, &open, 60);
            open = rows
                .into_iter()
                .filter_map(|row| match row.id {
                    Some(RowId::Group(group)) => Some(group),
                    _ => None,
                })
                .collect();
        }
        let rows = render(&report, &open, 22);
        let text = body(&rows);
        for expected in [
            "org/repo",
            "Local",
            "Project · miso",
            "Tool call",
            "~111",
            "docs",
            "logs",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.line.to_string().contains("read-a"))
            .map(|r| r.id.as_ref().unwrap())
            .collect();
        assert_eq!(targets.len(), 2);
        assert_ne!(targets[0], targets[1]);
        for id in targets {
            assert!(rows.iter().any(|row|row.id.as_ref()==Some(id) && row.line.to_string().ends_with("~37")));
        }
        assert!(text.find("Free space").unwrap() > text.rfind("··········").unwrap());
    }
}
