//! The `/permissions` panel: every effective shell Permission Rule, grouped by where it comes
//! from. Session rules are editable; Config and Default rules are read-only, with the Config
//! rules annotated by the file they came from.
//!
//! [`PermissionsProps`] carries the rules, the panel's entry state and the theme; the panel in
//! `components::permissions` owns the entry state and the keys that change it.

use crate::agent::shell_permissions::{PermissionRule, ShellRules};
use crate::identity::Same;
use crate::ui::component::View;
use crate::ui::realm::text::{sanitize_terminal_text, wrapped_rows};
use crate::ui::theme::UiTheme;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Text},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use std::sync::Arc;

/// The rules and paths fixed at startup: Default and Config rules, where the Config came from, and
/// the read-only workspaces. Built once when the panel opens and shared by `Arc`.
#[derive(Debug, Clone, Default)]
pub(crate) struct PermissionsSources {
    pub defaults: Vec<PermissionRule>,
    pub config: Vec<PermissionRule>,
    pub config_path: String,
    /// Read-only workspaces from `[permissions] read_roots`.
    pub read_roots: Vec<String>,
}

/// Every rule the panel shows.
#[derive(Debug, Clone, Default)]
pub(crate) struct PermissionsData {
    pub sources: Arc<PermissionsSources>,
    pub session: ShellRules,
}

impl PartialEq for PermissionsData {
    /// The startup sources never change while the panel is open, so identity decides. The Session
    /// rules are compared by value: they are bounded by `MAX_SESSION_PERMISSION_RULES` (256).
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.sources, &other.sources) && self.session == other.session
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PermissionsProps {
    pub data: PermissionsData,
    /// Index into the Session rules; Config and Default rows are never selectable.
    pub selected: usize,
    /// The text being typed while adding a rule.
    pub adding: Option<String>,
    pub error: Option<String>,
    pub theme: UiTheme,
}

impl Same for PermissionsProps {
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Default)]
pub(crate) struct PermissionsView {
    lines: Vec<Line<'static>>,
    selected_line: Option<usize>,
    border: ratatui::style::Style,
    /// First visible row; it follows the selection and so depends on the width drawn at.
    scroll: u16,
}

impl View for PermissionsView {
    type Props = PermissionsProps;

    fn update(&mut self, props: &PermissionsProps) {
        (self.lines, self.selected_line) = lines(props);
        self.border = props.theme.accent_bold;
    }

    fn render(&mut self, area: Rect, frame: &mut Frame) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.border)
            .title(" Permissions ");
        let inner = block.inner(area);
        frame.render_widget(block, area);

        // Keep the selected row on screen. Rows on screen, not lines: a long rule or path wraps
        // onto several.
        if let Some(line) = self.selected_line.filter(|line| *line < self.lines.len()) {
            let start = wrapped_rows(&self.lines[..line], inner.width);
            let end = wrapped_rows(&self.lines[..=line], inner.width);
            if start < self.scroll {
                self.scroll = start;
            } else if inner.height > 0 && end > self.scroll.saturating_add(inner.height) {
                self.scroll = end.saturating_sub(inner.height);
            }
        }
        frame.render_widget(
            Paragraph::new(Text::from(self.lines.clone()))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            inner,
        );
    }
}

/// The lines to show, and the index of the selected Session row among them.
pub(crate) fn lines(props: &PermissionsProps) -> (Vec<Line<'static>>, Option<usize>) {
    let theme = &props.theme;
    let data = &props.data;
    let sources = &data.sources;
    let mut lines = vec![
        Line::styled(
            "Shell permission rules apply to this session and its Subagent Runs.",
            theme.secondary,
        ),
        Line::default(),
        Line::styled("Session rules (editable)", theme.primary_bold),
    ];
    let mut selected_line = None;
    if data.session.is_empty() {
        lines.push(Line::styled("    (none)", theme.secondary));
    }
    for (index, rule) in data.session.iter().enumerate() {
        let chosen = index == props.selected && props.adding.is_none();
        if chosen {
            selected_line = Some(lines.len());
        }
        lines.push(Line::styled(
            format!(
                "  {} {}",
                if chosen { ">" } else { " " },
                sanitize_terminal_text(&rule.to_string())
            ),
            if chosen {
                theme.accent_bold
            } else {
                theme.pre_text
            },
        ));
    }
    lines.push(Line::default());

    let config_heading = if sources.config_path.is_empty() {
        "Config rules (read-only)".to_string()
    } else {
        format!(
            "Config rules (read-only, from {})",
            sanitize_terminal_text(&sources.config_path)
        )
    };
    section(&mut lines, theme, &config_heading, sources.config.iter());
    lines.push(Line::default());
    section(
        &mut lines,
        theme,
        "Default rules (read-only)",
        sources.defaults.iter(),
    );
    lines.push(Line::default());
    lines.push(Line::styled(
        "Read-only workspaces (from miso.toml)",
        theme.primary_bold,
    ));
    if sources.read_roots.is_empty() {
        lines.push(Line::styled("    (none)", theme.secondary));
    }
    lines.extend(sources.read_roots.iter().map(|root| {
        Line::styled(
            format!("    {}", sanitize_terminal_text(root)),
            theme.secondary,
        )
    }));
    lines.push(Line::default());

    if let Some(error) = &props.error {
        lines.push(Line::styled(
            sanitize_terminal_text(error),
            theme.accent_bold,
        ));
    }
    let footer = match &props.adding {
        Some(text) => format!(
            "Add rule: {}_   (Enter: add | Esc: cancel)",
            sanitize_terminal_text(text)
        ),
        None if data.session.is_empty() => "A: add rule | Esc: close".to_string(),
        None => "Up/Down: select | A: add rule | D: remove selected | Esc: close".to_string(),
    };
    lines.push(Line::styled(footer, theme.secondary));
    (lines, selected_line)
}

fn section<'a>(
    lines: &mut Vec<Line<'static>>,
    theme: &UiTheme,
    heading: &str,
    rules: impl Iterator<Item = &'a PermissionRule>,
) {
    lines.push(Line::styled(heading.to_string(), theme.primary_bold));
    let before = lines.len();
    lines.extend(rules.map(|rule| {
        Line::styled(
            format!("    {}", sanitize_terminal_text(&rule.to_string())),
            theme.secondary,
        )
    }));
    if lines.len() == before {
        lines.push(Line::styled("    (none)", theme.secondary));
    }
}
