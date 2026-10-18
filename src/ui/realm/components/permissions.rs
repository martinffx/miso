//! The `/permissions` panel: every effective shell Permission Rule, grouped by where it comes
//! from. Session rules are editable; Config and Default rules are read-only, with the Config
//! rules annotated by the file they came from.

use crate::agent::protocol::AgentEvent;
use crate::agent::shell_permissions::PermissionRule;
use crate::ui::realm::components::prompt::is_focus_prompt_key;
use crate::ui::realm::text::{sanitize_terminal_text, wrapped_rows};
use crate::ui::realm::types::UiMsg;
use crate::ui::theme::{UiTheme, default_theme, resolve};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use serde::{Deserialize, Serialize};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub const PERMISSIONS_DATA_ATTR: &str = "miso.permissions.data";
pub const PERMISSIONS_THEME_ATTR: &str = "miso.permissions.theme";

/// Everything the panel shows. Rules are typed, so the panel never holds a malformed one; the
/// JSON form only carries it across the component attribute boundary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsData {
    pub defaults: Vec<PermissionRule>,
    pub config: Vec<PermissionRule>,
    pub config_path: String,
    /// Read-only workspaces from `[permissions] read_roots`.
    pub read_roots: Vec<String>,
    pub session: Vec<PermissionRule>,
}

pub struct PermissionsPanel {
    data: PermissionsData,
    /// Index into the Session rules; Config and Default rows are never selectable.
    selected: usize,
    /// The text being typed while adding a rule.
    adding: Option<String>,
    error: Option<String>,
    scroll: u16,
    theme: UiTheme,
}

impl PermissionsPanel {
    pub fn new() -> Self {
        Self {
            data: PermissionsData::default(),
            selected: 0,
            adding: None,
            error: None,
            scroll: 0,
            theme: default_theme(),
        }
    }

    /// The lines to show, and the index of the selected Session row among them.
    fn lines(&self) -> (Vec<Line<'static>>, Option<usize>) {
        let mut lines = vec![
            Line::styled(
                "Shell permission rules apply to this session and its Subagent Runs.",
                self.theme.secondary,
            ),
            Line::default(),
            Line::styled("Session rules (editable)", self.theme.primary_bold),
        ];
        let mut selected_line = None;
        if self.data.session.is_empty() {
            lines.push(Line::styled("    (none)", self.theme.secondary));
        }
        for (index, rule) in self.data.session.iter().enumerate() {
            let chosen = index == self.selected && self.adding.is_none();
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
                    self.theme.accent_bold
                } else {
                    self.theme.pre_text
                },
            ));
        }
        lines.push(Line::default());

        let config_heading = if self.data.config_path.is_empty() {
            "Config rules (read-only)".to_string()
        } else {
            format!(
                "Config rules (read-only, from {})",
                sanitize_terminal_text(&self.data.config_path)
            )
        };
        self.section(&mut lines, &config_heading, &self.data.config);
        lines.push(Line::default());
        self.section(&mut lines, "Default rules (read-only)", &self.data.defaults);
        lines.push(Line::default());
        lines.push(Line::styled(
            "Read-only workspaces (from miso.toml)",
            self.theme.primary_bold,
        ));
        if self.data.read_roots.is_empty() {
            lines.push(Line::styled("    (none)", self.theme.secondary));
        }
        lines.extend(self.data.read_roots.iter().map(|root| {
            Line::styled(
                format!("    {}", sanitize_terminal_text(root)),
                self.theme.secondary,
            )
        }));
        lines.push(Line::default());

        if let Some(error) = &self.error {
            lines.push(Line::styled(
                sanitize_terminal_text(error),
                self.theme.accent_bold,
            ));
        }
        let footer = match &self.adding {
            Some(text) => format!(
                "Add rule: {}_   (Enter: add | Esc: cancel)",
                sanitize_terminal_text(text)
            ),
            None if self.data.session.is_empty() => "A: add rule | Esc: close".to_string(),
            None => "Up/Down: select | A: add rule | D: remove selected | Esc: close".to_string(),
        };
        lines.push(Line::styled(footer, self.theme.secondary));
        (lines, selected_line)
    }

    fn section(&self, lines: &mut Vec<Line<'static>>, heading: &str, rules: &[PermissionRule]) {
        lines.push(Line::styled(heading.to_string(), self.theme.primary_bold));
        if rules.is_empty() {
            lines.push(Line::styled("    (none)", self.theme.secondary));
        }
        lines.extend(rules.iter().map(|rule| {
            Line::styled(
                format!("    {}", sanitize_terminal_text(&rule.to_string())),
                self.theme.secondary,
            )
        }));
    }
}

impl Default for PermissionsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Component for PermissionsPanel {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.theme.accent_bold)
            .title(" Permissions ");
        let inner = block.inner(area);
        frame.render_widget(block, area);

        // Keep the selected row on screen.
        let (lines, selected_line) = self.lines();
        // Rows on screen, not lines: a long rule or path wraps onto several.
        if let Some(line) = selected_line.filter(|line| *line < lines.len()) {
            let start = wrapped_rows(&lines[..line], inner.width);
            let end = wrapped_rows(&lines[..=line], inner.width);
            if start < self.scroll {
                self.scroll = start;
            } else if inner.height > 0 && end > self.scroll.saturating_add(inner.height) {
                self.scroll = end.saturating_sub(inner.height);
            }
        }
        frame.render_widget(
            Paragraph::new(Text::from(lines))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            inner,
        );
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Custom(PERMISSIONS_THEME_ATTR)
            && let AttrValue::String(theme_name) = value
        {
            self.theme = resolve(&theme_name);
            return;
        }
        if attr == Attribute::Custom(PERMISSIONS_DATA_ATTR)
            && let AttrValue::String(value) = value
            && let Ok(data) = serde_json::from_str::<PermissionsData>(&value)
        {
            self.selected = self.selected.min(data.session.len().saturating_sub(1));
            self.data = data;
        }
    }

    fn state(&self) -> State {
        State::Single(StateValue::String(self.data.session.len().to_string()))
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for PermissionsPanel {
    fn on(&mut self, event: &Event<AgentEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;

        // Ctrl-O hands the keyboard to a prompt that is waiting; it never becomes rule text.
        if is_focus_prompt_key(key) {
            return Some(UiMsg::FocusPrompt);
        }

        if let Some(text) = self.adding.as_mut() {
            return match key.code {
                Key::Esc => {
                    self.adding = None;
                    self.error = None;
                    None
                }
                Key::Enter => match PermissionRule::try_from(text.clone()) {
                    Ok(rule) => {
                        self.adding = None;
                        self.error = None;
                        Some(UiMsg::PermissionsAdd(rule))
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        None
                    }
                },
                Key::Backspace => {
                    text.pop();
                    None
                }
                Key::Char(ch)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    text.push(ch);
                    None
                }
                _ => None,
            };
        }

        match key.code {
            Key::Esc => Some(UiMsg::PermissionsClose),
            Key::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(self.data.session.len().saturating_sub(1));
                None
            }
            Key::Char('a' | 'A') => {
                self.adding = Some(String::new());
                self.error = None;
                None
            }
            Key::Char('d' | 'D') | Key::Delete => self
                .data
                .session
                .get(self.selected)
                .cloned()
                .map(UiMsg::PermissionsRemove),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::component::AppComponent;
    use tuirealm::event::KeyEvent;

    fn key(code: Key) -> Event<AgentEvent> {
        Event::Keyboard(KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    fn panel(session: &[&str]) -> PermissionsPanel {
        let mut panel = PermissionsPanel::new();
        panel.attr(
            Attribute::Custom(PERMISSIONS_DATA_ATTR),
            AttrValue::String(
                serde_json::to_string(&PermissionsData {
                    defaults: vec![rule("ls *"), rule("pwd")],
                    config: vec![rule("cargo test *")],
                    config_path: "/home/u/.config/miso/miso.toml".into(),
                    read_roots: vec!["/home/u/code/other-repo".into()],
                    session: session.iter().map(|text| rule(text)).collect(),
                })
                .unwrap(),
            ),
        );
        panel
    }

    #[test]
    fn read_only_workspaces_are_listed_after_the_default_rules() {
        let text = rendered(&panel(&[]));
        let defaults = text.find("Default rules (read-only)").expect(&text);
        let roots = text
            .find("Read-only workspaces (from miso.toml)")
            .expect(&text);
        assert!(defaults < roots, "{text}");
        assert!(text.contains("/home/u/code/other-repo"), "{text}");
    }

    fn rendered(panel: &PermissionsPanel) -> String {
        panel
            .lines()
            .0
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn type_text(panel: &mut PermissionsPanel, text: &str) {
        for ch in text.chars() {
            panel.on(&key(Key::Char(ch)));
        }
    }

    #[test]
    fn permissions_panel_groups_sources_and_locks_readonly() {
        let mut panel = panel(&["make *", "just build"]);
        let text = rendered(&panel);

        let session = text.find("Session rules (editable)").expect(&text);
        let config = text
            .find("Config rules (read-only, from /home/u/.config/miso/miso.toml)")
            .expect(&text);
        let defaults = text.find("Default rules (read-only)").expect(&text);
        assert!(session < config && config < defaults, "{text}");
        for shown in ["make *", "just build", "cargo test *", "ls *", "pwd"] {
            assert!(text.contains(shown), "{shown} missing from\n{text}");
        }

        // Only Session rows can be selected or removed: the selection never leaves them.
        assert!(text.contains("> make *"), "{text}");
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        let text = rendered(&panel);
        assert!(text.contains("> just build"), "{text}");
        assert!(
            !text.contains("> cargo test *") && !text.contains("> ls *"),
            "{text}"
        );
        assert_eq!(
            panel.on(&key(Key::Char('d'))),
            Some(UiMsg::PermissionsRemove(rule("just build")))
        );

        // With no Session rules there is nothing to remove, whatever is on screen.
        let mut only_readonly = self::panel(&[]);
        assert_eq!(only_readonly.on(&key(Key::Char('d'))), None);
        assert_eq!(only_readonly.on(&key(Key::Delete)), None);
        let text = rendered(&only_readonly);
        assert!(text.contains("(none)"), "{text}");
        assert!(!text.contains("D: remove"), "{text}");
    }

    #[test]
    fn add_and_remove_emit_root_commands() {
        let mut panel = panel(&["make *", "just build"]);

        assert_eq!(panel.on(&key(Key::Char('a'))), None);
        assert!(rendered(&panel).contains("Add rule: _"));
        type_text(&mut panel, "npm  run *");
        assert!(rendered(&panel).contains("Add rule: npm  run *_"));
        assert_eq!(
            panel.on(&key(Key::Enter)),
            Some(UiMsg::PermissionsAdd(rule("npm run *")))
        );
        assert!(!rendered(&panel).contains("Add rule:"), "back to browsing");

        panel.on(&key(Key::Down));
        assert_eq!(
            panel.on(&key(Key::Delete)),
            Some(UiMsg::PermissionsRemove(rule("just build")))
        );
    }

    #[test]
    fn a_malformed_rule_is_explained_and_not_sent() {
        let mut panel = panel(&[]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "cargo * test");
        assert_eq!(panel.on(&key(Key::Enter)), None);
        let text = rendered(&panel);
        assert!(text.contains("final standalone word"), "{text}");
        assert!(
            text.contains("Add rule: cargo * test_"),
            "still editing: {text}"
        );

        // Backspace fixes it; a blank rule is refused too.
        for _ in 0.."cargo * test".len() {
            panel.on(&key(Key::Backspace));
        }
        assert_eq!(panel.on(&key(Key::Enter)), None);
        assert!(rendered(&panel).contains("blank"));

        type_text(&mut panel, "make");
        assert_eq!(
            panel.on(&key(Key::Enter)),
            Some(UiMsg::PermissionsAdd(rule("make")))
        );
    }

    #[test]
    fn escape_cancels_adding_before_it_closes_the_panel() {
        let mut panel = panel(&["make *"]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "partial");
        assert_eq!(panel.on(&key(Key::Esc)), None, "cancels the entry only");
        assert!(!rendered(&panel).contains("Add rule:"));
        assert_eq!(panel.on(&key(Key::Esc)), Some(UiMsg::PermissionsClose));
    }

    #[test]
    fn typing_while_adding_does_not_trigger_browse_shortcuts() {
        let mut panel = panel(&["make *"]);
        panel.on(&key(Key::Char('a')));
        type_text(&mut panel, "add dir");
        // `a` and `d` were text, not commands.
        assert!(rendered(&panel).contains("Add rule: add dir_"));
    }

    #[test]
    fn selection_is_clamped_when_rules_are_removed() {
        let mut panel = panel(&["a", "b", "c"]);
        panel.on(&key(Key::Down));
        panel.on(&key(Key::Down));
        assert!(rendered(&panel).contains("> c"));
        panel.attr(
            Attribute::Custom(PERMISSIONS_DATA_ATTR),
            AttrValue::String(
                serde_json::to_string(&PermissionsData {
                    session: vec![rule("a")],
                    ..PermissionsData::default()
                })
                .unwrap(),
            ),
        );
        assert!(rendered(&panel).contains("> a"));
    }
}
