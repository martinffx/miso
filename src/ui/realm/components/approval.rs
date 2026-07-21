use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::sanitize_terminal_text;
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

pub const APPROVAL_SURFACE_ATTR: &str = "miso.approval.surface";
pub const APPROVAL_THEME_ATTR: &str = "miso.approval.theme";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalCall {
    pub command: String,
    pub timeout_ms: u64,
    pub decision: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalSurfaceData {
    pub calls: Vec<ApprovalCall>,
    pub workspace_root: String,
    pub shell: String,
    pub show_warning: bool,
}

pub struct ApprovalSurface {
    data: Option<ApprovalSurfaceData>,
    selected: usize,
    scroll: u16,
    theme: UiTheme,
}

impl ApprovalSurface {
    pub fn new() -> Self {
        Self {
            data: None,
            selected: 0,
            scroll: 0,
            theme: default_theme(),
        }
    }

    fn ready_to_confirm(&self) -> bool {
        self.data.as_ref().is_some_and(|data| {
            !data.calls.is_empty()
                && data
                    .calls
                    .iter()
                    .all(|call| call.decision != "awaiting decision")
        })
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let Some(data) = &self.data else {
            return Vec::new();
        };

        let mut lines = Vec::new();
        if data.show_warning {
            lines.push(Line::styled(
                "WARNING: commands run unsandboxed with Miso's full process authority.",
                self.theme.badge_warn,
            ));
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            "Review every shell call before any approved command starts.",
            self.theme.secondary,
        ));
        lines.push(Line::default());

        for (index, call) in data.calls.iter().enumerate() {
            let marker = if index == self.selected { ">" } else { " " };
            lines.push(Line::styled(
                format!("{marker} Call {}: {}", index + 1, call.decision),
                if index == self.selected {
                    self.theme.accent_bold
                } else {
                    self.theme.primary_bold
                },
            ));
            lines.push(Line::styled("  Command (exact):", self.theme.secondary));
            lines.extend(
                sanitize_terminal_text(&call.command)
                    .split('\n')
                    .map(|line| Line::styled(format!("    {line}"), self.theme.pre_text)),
            );
            lines.push(Line::styled(
                format!("  Timeout: {} ms", call.timeout_ms),
                self.theme.secondary,
            ));
            lines.push(Line::styled(
                format!(
                    "  Workspace Root: {}",
                    sanitize_terminal_text(&data.workspace_root)
                ),
                self.theme.secondary,
            ));
            lines.push(Line::styled(
                format!("  Shell: {} -c", sanitize_terminal_text(&data.shell)),
                self.theme.secondary,
            ));
            lines.push(Line::default());
        }

        let footer = if self.ready_to_confirm() {
            "Enter: confirm decisions and start approved calls | PageUp/PageDown: scroll | Ctrl-C: cancel"
        } else {
            "Up/Down: select | A: approve | D: deny | PageUp/PageDown: scroll | Ctrl-C: cancel"
        };
        lines.push(Line::styled(footer, self.theme.secondary));
        lines
    }
}

impl Default for ApprovalSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl Component for ApprovalSurface {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(self.theme.accent_bold)
            .title(" Shell approval ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        frame.render_widget(
            Paragraph::new(Text::from(self.lines()))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            inner,
        );
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Custom(APPROVAL_THEME_ATTR)
            && let AttrValue::String(theme_name) = value
        {
            self.theme = resolve(&theme_name);
            return;
        }
        if attr == Attribute::Custom(APPROVAL_SURFACE_ATTR)
            && let AttrValue::String(value) = value
            && let Ok(data) = serde_json::from_str::<ApprovalSurfaceData>(&value)
        {
            self.selected = self.selected.min(data.calls.len().saturating_sub(1));
            self.data = Some(data);
        }
    }

    fn state(&self) -> State {
        State::Single(StateValue::String(
            self.data
                .as_ref()
                .map(|data| data.calls.len().to_string())
                .unwrap_or_default(),
        ))
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for ApprovalSurface {
    fn on(&mut self, event: &Event<AgentEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        let call_count = self.data.as_ref()?.calls.len();
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        match key.code {
            Key::Char('c' | 'C') if is_ctrl => Some(UiMsg::Interrupt),
            Key::Esc => Some(UiMsg::Interrupt),
            Key::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(call_count.saturating_sub(1));
                None
            }
            Key::PageUp => {
                self.scroll = self.scroll.saturating_sub(5);
                None
            }
            Key::PageDown => {
                self.scroll = self.scroll.saturating_add(5);
                None
            }
            Key::Char('a' | 'A') if !self.ready_to_confirm() => {
                Some(UiMsg::ApprovalDecide(self.selected, true))
            }
            Key::Char('d' | 'D') if !self.ready_to_confirm() => {
                Some(UiMsg::ApprovalDecide(self.selected, false))
            }
            Key::Enter if self.ready_to_confirm() => Some(UiMsg::ApprovalConfirm),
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

    fn surface(decision: &str) -> ApprovalSurface {
        let mut surface = ApprovalSurface::new();
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(
                serde_json::to_string(&ApprovalSurfaceData {
                    calls: vec![ApprovalCall {
                        command: "printf 'hello'".to_string(),
                        timeout_ms: 120_000,
                        decision: decision.to_string(),
                    }],
                    workspace_root: "/workspace".to_string(),
                    shell: "/bin/zsh".to_string(),
                    show_warning: true,
                })
                .unwrap(),
            ),
        );
        surface
    }

    #[test]
    fn approval_surface_routes_per_call_decisions_and_final_confirmation() {
        let mut undecided = surface("awaiting decision");
        assert_eq!(
            undecided.on(&key(Key::Char('a'))),
            Some(UiMsg::ApprovalDecide(0, true))
        );
        assert_eq!(undecided.on(&key(Key::Enter)), None);

        let mut decided = surface("approved");
        assert_eq!(decided.on(&key(Key::Enter)), Some(UiMsg::ApprovalConfirm));
    }

    #[test]
    fn approval_surface_includes_exact_command_and_execution_context() {
        let surface = surface("awaiting decision");
        let rendered = surface
            .lines()
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(rendered.contains("printf 'hello'"));
        assert!(rendered.contains("Timeout: 120000 ms"));
        assert!(rendered.contains("Workspace Root: /workspace"));
        assert!(rendered.contains("Shell: /bin/zsh -c"));
        assert!(rendered.contains("unsandboxed"));
    }
}
