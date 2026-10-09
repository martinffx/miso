use crate::agent::protocol::{AgentEvent, ApprovalBatch, ApprovalDecision};
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::{InterruptSource, UiMsg};
use crate::ui::theme::{UiTheme, default_theme, resolve};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub const APPROVAL_SURFACE_ATTR: &str = "miso.approval.surface";
pub const APPROVAL_THEME_ATTR: &str = "miso.approval.theme";

pub struct ApprovalSurface {
    data: Option<ApprovalBatch>,
    owner: String,
    selected: usize,
    scroll: u16,
    theme: UiTheme,
    warning_consumed: bool,
}

impl ApprovalSurface {
    pub fn new() -> Self {
        Self {
            data: None,
            owner: String::new(),
            selected: 0,
            scroll: 0,
            theme: default_theme(),
            warning_consumed: false,
        }
    }

    fn ready_to_confirm(&self) -> bool {
        self.data.as_ref().is_some_and(|data| {
            !data.calls.is_empty()
                && data
                    .calls
                    .iter()
                    .all(|call| call.decision != ApprovalDecision::Awaiting)
        })
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let Some(data) = &self.data else {
            return Vec::new();
        };

        let mut lines = Vec::new();
        if !self.owner.is_empty() {
            lines.push(Line::styled(
                sanitize_terminal_text(&self.owner),
                self.theme.primary_bold,
            ));
        }
        if !self.warning_consumed
            && data
                .calls
                .iter()
                .any(|call| call.request.details["command"].is_string())
        {
            lines.push(Line::styled(
                "Warning: approved commands run unsandboxed with Miso's full OS authority and inherited environment.",
                self.theme.secondary,
            ));
            lines.push(Line::default());
        }
        lines.push(Line::styled(
            "Review every tool call before approved calls start.",
            self.theme.secondary,
        ));
        lines.push(Line::default());

        for (index, call) in data.calls.iter().enumerate() {
            let marker = if index == self.selected { ">" } else { " " };
            let decision = match call.decision {
                ApprovalDecision::Awaiting => "awaiting decision",
                ApprovalDecision::Approved => "approved",
                ApprovalDecision::Denied => "denied",
            };
            lines.push(Line::styled(
                format!("{marker} Call {}: {decision}", index + 1),
                if index == self.selected {
                    self.theme.accent_bold
                } else {
                    self.theme.primary_bold
                },
            ));
            if let Some(command) = call.request.details["command"].as_str() {
                lines.push(Line::styled(
                    "  Command (tabs display as spaces):",
                    self.theme.secondary,
                ));
                lines.extend(
                    sanitize_terminal_text(command)
                        .split('\n')
                        .map(|line| Line::styled(format!("    {line}"), self.theme.pre_text)),
                );
                lines.push(Line::styled(
                    format!("  Timeout: {} ms", call.request.details["timeout_ms"]),
                    self.theme.secondary,
                ));
                for (label, key) in [("Workspace Root", "workspace_root"), ("Shell", "shell")] {
                    let value = call.request.details[key].as_str().unwrap_or_default();
                    let suffix = if key == "shell" { " -c" } else { "" };
                    lines.push(Line::styled(
                        format!("  {label}: {}{suffix}", sanitize_terminal_text(value)),
                        self.theme.secondary,
                    ));
                }
            } else {
                lines.push(Line::styled(
                    sanitize_terminal_text(&call.request.title),
                    self.theme.primary_bold,
                ));
                lines.push(Line::styled(
                    sanitize_terminal_text(&call.request.details.to_string()),
                    self.theme.secondary,
                ));
            }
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
            .title(" Tool approval ");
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
        if attr == Attribute::Custom("miso.approval.owner") {
            if let AttrValue::String(owner) = value {
                self.owner = owner;
            }
            return;
        }
        if attr == Attribute::Custom(APPROVAL_THEME_ATTR)
            && let AttrValue::String(theme_name) = value
        {
            self.theme = resolve(&theme_name);
            return;
        }
        if attr == Attribute::Custom(APPROVAL_SURFACE_ATTR)
            && let AttrValue::String(value) = value
            && let Ok(data) = serde_json::from_str::<Option<ApprovalBatch>>(&value)
        {
            if let Some(data) = &data {
                self.selected = self.selected.min(data.calls.len().saturating_sub(1));
            } else {
                self.warning_consumed |= self.data.as_ref().is_some_and(|data| {
                    data.calls
                        .iter()
                        .any(|call| call.request.details["command"].is_string())
                });
                self.selected = 0;
                self.scroll = 0;
            }
            self.data = data;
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
            Key::Char('c' | 'C') if is_ctrl => Some(UiMsg::Interrupt(InterruptSource::CtrlC)),
            Key::Esc => Some(UiMsg::Interrupt(InterruptSource::Esc)),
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

    fn surface(decision: ApprovalDecision) -> ApprovalSurface {
        let mut surface = ApprovalSurface::new();
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(
                serde_json::to_string(&ApprovalBatch {
                    calls: vec![crate::agent::protocol::ApprovalCall {
                        tool_item_id: uuid::Uuid::nil(),
                        name: "shell".into(),
request: crate::tool::ToolApproval { title: "Run shell command".into(), details: serde_json::json!({"command":"printf 'hello'".to_string(),"timeout_ms":120_000,"workspace_root":"/workspace".to_string(),"shell":"/bin/zsh".to_string()}) },
                        decision,
                    }],
                })
                .unwrap(),
            ),
        );
        surface
    }

    #[test]
    fn approval_surface_routes_per_call_decisions_and_final_confirmation() {
        let mut undecided = surface(ApprovalDecision::Awaiting);
        assert_eq!(
            undecided.on(&key(Key::Char('a'))),
            Some(UiMsg::ApprovalDecide(0, true))
        );
        assert_eq!(undecided.on(&key(Key::Enter)), None);

        let mut decided = surface(ApprovalDecision::Approved);
        assert_eq!(decided.on(&key(Key::Enter)), Some(UiMsg::ApprovalConfirm));
    }

    #[test]
    fn approval_owner_is_visible_and_sanitized() {
        let mut surface = surface(ApprovalDecision::Awaiting);
        surface.attr(
            Attribute::Custom("miso.approval.owner"),
            AttrValue::String("child \u{1b}[31mreviewer".into()),
        );
        let rendered = surface
            .lines()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("child reviewer"));
        assert!(!rendered.contains('\u{1b}'));
    }

    #[test]
    fn runtime_approval_renders_sanitized_facts_without_shell_warning() {
        let mut surface = surface(ApprovalDecision::Awaiting);
        let call = &mut surface.data.as_mut().unwrap().calls[0];
        call.name = "remote_action".into();
        call.request = crate::tool::ToolApproval {
            title: "Review \u{1b}[31mremote action".into(),
            details: serde_json::json!({"target":"record"}),
        };
        let rendered = surface
            .lines()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("remote action"));
        assert!(rendered.contains("record"));
        assert!(!rendered.contains('\u{1b}'));
        assert!(!rendered.contains("run unsandboxed"));
    }

    #[test]
    fn approval_surface_includes_command_context_and_one_time_warning() {
        let mut surface = surface(ApprovalDecision::Awaiting);
        let first_render = surface
            .lines()
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");

        assert!(first_render.contains("printf 'hello'"));
        assert!(first_render.contains("Timeout: 120000 ms"));
        assert!(first_render.contains("Workspace Root: /workspace"));
        assert!(first_render.contains("Shell: /bin/zsh -c"));
        assert!(first_render.contains("run unsandboxed"));

        let second_render = surface
            .lines()
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(second_render.contains("run unsandboxed"));

        let mut next_batch = surface.data.clone().unwrap();
        next_batch.calls[0].decision = ApprovalDecision::Approved;
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(serde_json::to_string(&next_batch).unwrap()),
        );
        assert!(
            surface
                .lines()
                .iter()
                .any(|line| line.to_string().contains("run unsandboxed"))
        );

        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String("null".to_string()),
        );
        assert!(surface.lines().is_empty());
        next_batch.calls[0].tool_item_id = uuid::Uuid::new_v4();
        next_batch.calls[0].decision = ApprovalDecision::Awaiting;
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(serde_json::to_string(&next_batch).unwrap()),
        );
        assert!(
            !surface
                .lines()
                .iter()
                .any(|line| line.to_string().contains("run unsandboxed"))
        );
    }
}
