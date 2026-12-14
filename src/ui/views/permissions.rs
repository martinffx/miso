//! The `/permissions` panel: every effective shell Permission Rule, grouped by where it comes
//! from. Session rules are editable; Config and Default rules are read-only, with the Config
//! rules annotated by the file they came from.
//!
//! [`PermissionsProps`] carries the rules, the panel's entry state and the theme; the panel in
//! `components::permissions` owns the entry state and the keys that change it.

use crate::agent::shell_permissions::{PermissionRule, ShellRules};
use crate::identity::{Same, same_by_eq};
use crate::ui::component::Memo;
use crate::ui::theme::UiTheme;
use crate::ui::views::text::{sanitize_terminal_text, wrapped_rows};
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span, Text},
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
    /// Yolo Mode is on for the root Session.
    pub yolo: bool,
    pub theme: UiTheme,
}

// By value: the startup sources by identity, the Session rules (bounded by
// `MAX_SESSION_PERMISSION_RULES`) and the entry state by `==`.
same_by_eq!(PermissionsProps);

/// What the panel's rows depend on: the props and the width they wrap at.
struct RowsKey {
    props: PermissionsProps,
    width: u16,
}

impl Same for RowsKey {
    fn same(&self, other: &Self) -> bool {
        self.width == other.width && self.props.same(&other.props)
    }
}

/// The panel's lines at one width, and the rows the selected Session rule spans when wrapped.
pub(crate) struct PermissionsRows {
    pub lines: Vec<Line<'static>>,
    /// The first row of the selected rule and the row after its last, at the width.
    pub selected_rows: Option<(u16, u16)>,
}

impl PermissionsRows {
    fn new(props: &PermissionsProps, width: u16) -> Self {
        let (lines, selected_line) = lines(props);
        let selected_rows = selected_line
            .filter(|line| *line < lines.len())
            .map(|line| {
                (
                    wrapped_rows(&lines[..line], width),
                    wrapped_rows(&lines[..=line], width),
                )
            });
        Self {
            lines,
            selected_rows,
        }
    }
}

/// The panel's rows in a `Memo`, so a frame that changes neither the props nor the width
/// neither rebuilds nor rewraps them. The panel owns it, beside its scroll.
#[derive(Default)]
pub(crate) struct PermissionsView {
    rows: Memo<RowsKey, PermissionsRows>,
}

impl PermissionsView {
    /// The rows for `props` at `width`, built only when either changed since the last call.
    pub(crate) fn rows(&mut self, props: &PermissionsProps, width: u16) -> &PermissionsRows {
        self.rows_with(props, width, PermissionsRows::new)
    }

    /// `rows` with the builder given, so a test can count the builds.
    fn rows_with(
        &mut self,
        props: &PermissionsProps,
        width: u16,
        build: impl FnOnce(&PermissionsProps, u16) -> PermissionsRows,
    ) -> &PermissionsRows {
        let key = RowsKey {
            props: props.clone(),
            width,
        };
        self.rows.get(key, |key| build(&key.props, key.width))
    }

    /// Draws the panel into `area`. `scroll` is the first visible row and belongs to the caller:
    /// the draw moves it to keep the selected row on screen at the width and height drawn.
    pub(crate) fn draw(
        &mut self,
        props: &PermissionsProps,
        scroll: &mut u16,
        area: Rect,
        frame: &mut Frame,
    ) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(props.theme.accent_bold)
            .title(" Permissions ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let rows = self.rows(props, inner.width);

        // Keep the selected row on screen. Rows on screen, not lines: a long rule or path wraps
        // onto several.
        if let Some((start, end)) = rows.selected_rows {
            if start < *scroll {
                *scroll = start;
            } else if inner.height > 0 && end > scroll.saturating_add(inner.height) {
                *scroll = end.saturating_sub(inner.height);
            }
        }
        let text = Text::from(rows.lines.iter().map(borrowed).collect::<Vec<_>>());
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((*scroll, 0)),
            inner,
        );
    }
}

/// `line` borrowing its text, so a draw from the cached rows copies no strings.
fn borrowed<'a>(line: &'a Line<'static>) -> Line<'a> {
    Line {
        style: line.style,
        alignment: line.alignment,
        spans: line
            .spans
            .iter()
            .map(|span| Span::styled(span.content.as_ref(), span.style))
            .collect(),
    }
}

/// The lines to show, and the index of the selected Session row among them.
pub(crate) fn lines(props: &PermissionsProps) -> (Vec<Line<'static>>, Option<usize>) {
    let theme = &props.theme;
    let data = &props.data;
    let sources = &data.sources;
    let mut lines = vec![Line::styled(
        "Shell permission rules apply to this session and its Subagent Runs.",
        theme.secondary,
    )];
    if props.yolo {
        lines.push(Line::styled(
            "Yolo Mode on: readable in-workspace shell calls run without a prompt; unreadable or outside-workspace ones are refused; a program run by a path outside the workspace follows the rules below",
            theme.badge_warn,
        ));
    }
    lines.push(Line::default());
    lines.push(Line::styled("Session rules (editable)", theme.primary_bold));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    fn props(session: &[&str], selected: usize) -> PermissionsProps {
        PermissionsProps {
            data: PermissionsData {
                sources: Arc::new(PermissionsSources::default()),
                session: ShellRules::try_from(session.iter().map(|t| rule(t)).collect::<Vec<_>>())
                    .unwrap(),
            },
            selected,
            adding: None,
            error: None,
            yolo: false,
            theme: UiTheme::default(),
        }
    }

    /// Asks `view` for the rows of `props` at `width` and says whether that built them.
    fn built(view: &mut PermissionsView, props: &PermissionsProps, width: u16) -> bool {
        let mut builds = 0;
        view.rows_with(props, width, |props, width| {
            builds += 1;
            PermissionsRows::new(props, width)
        });
        builds == 1
    }

    #[test]
    fn the_rows_are_built_only_when_the_props_or_the_width_change() {
        let mut view = PermissionsView::default();
        let base = props(&["make *", "just build"], 0);
        assert!(built(&mut view, &base, 40), "the first draw builds");
        assert!(!built(&mut view, &base.clone(), 40), "equal props reuse");

        assert!(built(&mut view, &base, 20), "a width change rebuilds");
        assert!(!built(&mut view, &base, 20));

        let selected = props(&["make *", "just build"], 1);
        assert!(
            built(&mut view, &selected, 20),
            "a selection change rebuilds"
        );
        assert!(!built(&mut view, &selected, 20));

        let added = props(&["make *", "just build", "npm run *"], 1);
        assert!(built(&mut view, &added, 20), "a rule change rebuilds");
        assert!(!built(&mut view, &added, 20));
    }

    #[test]
    fn the_selected_rows_follow_the_wrap_width() {
        let mut view = PermissionsView::default();
        let long = format!("echo {}", "x".repeat(30));
        let props = props(&["make *", &long], 1);
        let wide = view.rows(&props, 80).selected_rows.unwrap();
        assert_eq!(wide.1 - wide.0, 1);
        let narrow = view.rows(&props, 10).selected_rows.unwrap();
        assert!(narrow.1 - narrow.0 > 1, "{narrow:?}");
    }
}
