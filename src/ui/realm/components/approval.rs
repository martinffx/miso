use crate::agent::protocol::AgentEvent;
use crate::agent::shell_permissions::PermissionRule;
use crate::ui::realm::prompts::ApprovalPrompt;
use crate::ui::realm::text::{sanitize_terminal_text, wrapped_rows};
use crate::ui::realm::types::{InterruptSource, UiMsg};
use crate::ui::theme::{UiTheme, default_theme, resolve};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use std::collections::HashSet;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::{Constraint, Layout, Rect};
use tuirealm::state::{State, StateValue};

pub const APPROVAL_SURFACE_ATTR: &str = "miso.approval.surface";
pub const APPROVAL_THEME_ATTR: &str = "miso.approval.theme";
/// JSON of `Vec<Vec<PermissionRule>>`: the rules each call offers for "don't ask again", already
/// parsed by the approval queue, indexed like the prompt's calls.
pub const APPROVAL_PROPOSALS_ATTR: &str = "miso.approval.proposals";

/// Lines of a command shown before the rest is folded behind "view all". Approving never waits
/// on viewing the rest.
const COMMAND_CLIP_LINES: usize = 12;

pub struct ApprovalSurface {
    data: Option<ApprovalPrompt>,
    proposals: Vec<Vec<PermissionRule>>,
    /// Calls whose full command the user chose to view, by tool item id.
    expanded: HashSet<uuid::Uuid>,
    owner: String,
    /// The call a decision key applies to, by id: an index would slide onto the next call as soon
    /// as the selected one is decided.
    selected: Option<uuid::Uuid>,
    /// Set by `view` once the selected call has been drawn; a selection change or a decision
    /// clears it. A decision key is ignored until the user has seen the call it would decide.
    armed: bool,
    scroll: u16,
    /// Set when the selection or its content changed; the next render scrolls the selected call
    /// into view, then clears it so PageUp/PageDown still scroll freely.
    follow_selection: bool,
    theme: UiTheme,
    warning_consumed: bool,
}

/// What the surface shows: the scrolling body, a footer that stays on screen, and the rows the
/// selected call occupies in the body.
struct Rendering {
    body: Vec<Line<'static>>,
    footer: Line<'static>,
    selected: std::ops::Range<usize>,
}

impl ApprovalSurface {
    pub fn new() -> Self {
        Self {
            data: None,
            proposals: Vec::new(),
            expanded: HashSet::new(),
            owner: String::new(),
            selected: None,
            armed: false,
            scroll: 0,
            follow_selection: true,
            theme: default_theme(),
            warning_consumed: false,
        }
    }

    /// Where the selected call sits in the prompt.
    fn selected_index(&self) -> Option<usize> {
        let id = self.selected?;
        self.data
            .as_ref()?
            .calls
            .iter()
            .position(|call| call.tool_item_id == id)
    }

    /// Whether the selected call can be approved with "don't ask again": it offers at least one
    /// rule.
    fn can_remember(&self) -> bool {
        self.selected_index().is_some_and(|index| {
            self.proposals
                .get(index)
                .is_some_and(|rules| !rules.is_empty())
        })
    }

    /// How many lines the selected call's command has, if it is a shell call.
    fn selected_command_lines(&self) -> Option<usize> {
        let call = self.data.as_ref()?.calls.get(self.selected_index()?)?;
        let command = call.request.details["command"].as_str()?;
        Some(sanitize_terminal_text(command).split('\n').count())
    }

    /// `V` applies when the selected command is long enough to have been clipped.
    fn can_toggle_view(&self) -> bool {
        self.selected_command_lines()
            .is_some_and(|count| count > COMMAND_CLIP_LINES)
    }

    fn selected_expanded(&self) -> bool {
        self.selected.is_some_and(|id| self.expanded.contains(&id))
    }

    #[cfg(test)]
    fn lines(&self) -> Vec<Line<'static>> {
        let Some(layout) = self.rendering() else {
            return Vec::new();
        };
        let mut lines = layout.body;
        lines.push(layout.footer);
        lines
    }

    fn rendering(&self) -> Option<Rendering> {
        let data = self.data.as_ref()?;
        let selected_index = self.selected_index();
        let mut selected = 0..0;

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
            "Each decision takes effect at once: approving starts the call.",
            self.theme.secondary,
        ));
        lines.push(Line::default());

        for (index, call) in data.calls.iter().enumerate() {
            let call_start = lines.len();
            let marker = if Some(index) == selected_index {
                ">"
            } else {
                " "
            };
            lines.push(Line::styled(
                format!("{marker} Call {}: awaiting decision", index + 1),
                if Some(index) == selected_index {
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
                let command_lines: Vec<String> = sanitize_terminal_text(command)
                    .split('\n')
                    .map(str::to_owned)
                    .collect();
                let long = command_lines.len() > COMMAND_CLIP_LINES;
                let clipped = long && !self.expanded.contains(&call.tool_item_id);
                let shown = if clipped {
                    &command_lines[..COMMAND_CLIP_LINES]
                } else {
                    &command_lines[..]
                };
                lines.extend(
                    shown
                        .iter()
                        .map(|line| Line::styled(format!("    {line}"), self.theme.pre_text)),
                );
                if long {
                    let note = if clipped {
                        format!(
                            "    [{} more lines] press V to view all",
                            command_lines.len() - COMMAND_CLIP_LINES
                        )
                    } else {
                        "    [showing all lines] press V to collapse".to_string()
                    };
                    lines.push(Line::styled(note, self.theme.secondary));
                }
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
            if Some(index) == selected_index && self.can_remember() {
                lines.push(Line::styled(
                    "  Approving with R also allows these commands without asking, for this session and its Subagent Runs:",
                    self.theme.secondary,
                ));
                lines.extend(self.proposals[index].iter().map(|rule| {
                    Line::styled(
                        format!("    {}", sanitize_terminal_text(&rule.to_string())),
                        self.theme.pre_text,
                    )
                }));
            }
            if Some(index) == selected_index {
                selected = call_start..lines.len();
            }
            lines.push(Line::default());
        }

        let view = if !self.can_toggle_view() {
            ""
        } else if self.selected_expanded() {
            " | V: collapse"
        } else {
            " | V: view all"
        };
        let remember = if self.can_remember() {
            " | R: approve and don't ask again"
        } else {
            ""
        };
        let footer = format!(
            "Up/Down: select | A: approve | D: deny{remember}{view} | PageUp/PageDown: scroll | Ctrl-C: cancel"
        );
        Some(Rendering {
            body: lines,
            footer: Line::styled(footer, self.theme.secondary),
            selected,
        })
    }
}

impl ApprovalSurface {
    /// The selected call, for a decision: only once it has been drawn, and only once. The next
    /// decision needs the next call to be selected and drawn first.
    fn take_armed_selection(&mut self) -> Option<uuid::Uuid> {
        if !std::mem::take(&mut self.armed) {
            return None;
        }
        self.selected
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
        let Some(layout) = self.rendering() else {
            return;
        };
        // The footer stays on screen so the available actions are always visible.
        let footer_height = wrapped_rows(std::slice::from_ref(&layout.footer), inner.width)
            .clamp(1, (inner.height / 2).max(1));
        let [body_area, footer_area] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(footer_height)]).areas(inner);
        if std::mem::take(&mut self.follow_selection) && body_area.height > 0 {
            // Rows on screen, not lines: a long line wraps onto several.
            let start = wrapped_rows(&layout.body[..layout.selected.start], inner.width);
            let end = wrapped_rows(&layout.body[..layout.selected.end], inner.width);
            if start < self.scroll {
                self.scroll = start;
            } else if end > self.scroll.saturating_add(body_area.height) {
                // Show the whole call when it fits, otherwise at least its start.
                self.scroll = end.saturating_sub(body_area.height).min(start);
            }
        }
        frame.render_widget(
            Paragraph::new(Text::from(layout.body))
                .wrap(Wrap { trim: false })
                .scroll((self.scroll, 0)),
            body_area,
        );
        frame.render_widget(
            Paragraph::new(Text::from(layout.footer)).wrap(Wrap { trim: false }),
            footer_area,
        );
        self.armed = body_area.height > 0 && !layout.selected.is_empty();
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
        if attr == Attribute::Custom(APPROVAL_PROPOSALS_ATTR) {
            if let AttrValue::String(value) = value {
                self.proposals = serde_json::from_str(&value).unwrap_or_default();
                self.follow_selection = true;
            }
            return;
        }
        if attr == Attribute::Custom(APPROVAL_SURFACE_ATTR)
            && let AttrValue::String(value) = value
            && let Ok(data) = serde_json::from_str::<Option<ApprovalPrompt>>(&value)
        {
            if let Some(data) = &data {
                if !data
                    .calls
                    .iter()
                    .any(|call| Some(call.tool_item_id) == self.selected)
                {
                    self.selected = data.calls.first().map(|call| call.tool_item_id);
                    self.armed = false;
                }
                self.follow_selection = true;
            } else {
                self.warning_consumed |= self.data.as_ref().is_some_and(|data| {
                    data.calls
                        .iter()
                        .any(|call| call.request.details["command"].is_string())
                });
                self.selected = None;
                self.armed = false;
                self.scroll = 0;
                self.expanded.clear();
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
        let calls = &self.data.as_ref()?.calls;
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Ctrl-A and friends belong to the composer's line editing; only the bare key decides.
        let bare = (key.modifiers - KeyModifiers::SHIFT).is_empty();

        match key.code {
            Key::Char('c' | 'C') if is_ctrl => Some(UiMsg::Interrupt(InterruptSource::CtrlC)),
            Key::Esc => Some(UiMsg::Interrupt(InterruptSource::Esc)),
            Key::Up | Key::Down => {
                let last = calls.len().saturating_sub(1);
                let current = self.selected_index().unwrap_or(0);
                let next = if key.code == Key::Up {
                    current.saturating_sub(1)
                } else {
                    (current + 1).min(last)
                };
                if next != current {
                    self.selected = calls.get(next).map(|call| call.tool_item_id);
                    self.armed = false;
                }
                self.follow_selection = true;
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
            Key::Char('a' | 'A') if bare => {
                Some(UiMsg::ApprovalDecide(self.take_armed_selection()?, true))
            }
            Key::Char('d' | 'D') if bare => {
                Some(UiMsg::ApprovalDecide(self.take_armed_selection()?, false))
            }
            Key::Char('v' | 'V') if self.can_toggle_view() => {
                if let Some(id) = self.selected
                    && !self.expanded.remove(&id)
                {
                    self.expanded.insert(id);
                }
                None
            }
            Key::Char('r' | 'R') if bare && self.can_remember() => {
                Some(UiMsg::ApprovalRemember(self.take_armed_selection()?))
            }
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

    fn surface_with_command(command: &str) -> ApprovalSurface {
        let mut surface = ApprovalSurface::new();
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(
                serde_json::to_string(&ApprovalPrompt {
                    calls: vec![crate::ui::realm::prompts::ApprovalCall {
                        tool_item_id: uuid::Uuid::nil(),
                        name: "shell".into(),
request: crate::tool::ToolApproval { shell: None, title: "Run shell command".into(), details: serde_json::json!({"command":command.to_string(),"timeout_ms":120_000,"workspace_root":"/workspace".to_string(),"shell":"/bin/zsh".to_string()}) },
                    }],
                })
                .unwrap(),
            ),
        );
        surface
    }

    #[test]
    fn approval_surface_routes_decisions_by_item_id() {
        let mut surface = surface_with_command("printf 'hello'");
        screen(&mut surface, 100, 30);
        assert_eq!(
            surface.on(&key(Key::Char('a'))),
            Some(UiMsg::ApprovalDecide(uuid::Uuid::nil(), true))
        );
        screen(&mut surface, 100, 30);
        assert_eq!(
            surface.on(&key(Key::Char('d'))),
            Some(UiMsg::ApprovalDecide(uuid::Uuid::nil(), false))
        );
        // Each decision takes effect on its own: there is no confirm step.
        assert_eq!(surface.on(&key(Key::Enter)), None);
    }

    fn with_proposals(surface: &mut ApprovalSurface, rules: &[&str]) {
        let rules: Vec<Vec<crate::agent::shell_permissions::PermissionRule>> = vec![
            rules
                .iter()
                .map(|text| {
                    crate::agent::shell_permissions::PermissionRule::try_from((*text).to_owned())
                        .unwrap()
                })
                .collect(),
        ];
        surface.attr(
            Attribute::Custom(APPROVAL_PROPOSALS_ATTR),
            AttrValue::String(serde_json::to_string(&rules).unwrap()),
        );
    }

    fn rendered(surface: &ApprovalSurface) -> String {
        surface
            .lines()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn numbered_command(lines: usize) -> String {
        (1..=lines)
            .map(|n| format!("echo line-{n}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn three_long_calls() -> ApprovalSurface {
        let calls: Vec<_> = (0..3)
            .map(|n| crate::ui::realm::prompts::ApprovalCall {
                tool_item_id: uuid::Uuid::from_u128(n + 1),
                name: "shell".into(),
                request: crate::tool::ToolApproval {
                    shell: None,
                    title: "Run shell command".into(),
                    details: serde_json::json!({
                        "command": numbered_command(14),
                        "timeout_ms": 120_000,
                        "workspace_root": "/workspace",
                        "shell": "/bin/zsh",
                    }),
                },
            })
            .collect();
        let mut surface = ApprovalSurface::new();
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(serde_json::to_string(&ApprovalPrompt { calls }).unwrap()),
        );
        surface
    }

    fn screen(surface: &mut ApprovalSurface, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| surface.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_decision_waits_for_the_selected_call_to_be_drawn() {
        let mut surface = three_long_calls();
        let first = uuid::Uuid::from_u128(1);
        let second = uuid::Uuid::from_u128(2);

        // Never drawn: nothing is decided.
        assert_eq!(surface.on(&key(Key::Char('a'))), None);

        screen(&mut surface, 100, 30);
        assert_eq!(
            surface.on(&key(Key::Char('a'))),
            Some(UiMsg::ApprovalDecide(first, true))
        );
        // The commit disarms: a repeat before the next draw decides nothing.
        assert_eq!(surface.on(&key(Key::Char('a'))), None);

        // Moving the selection disarms until the new call is drawn.
        screen(&mut surface, 100, 30);
        surface.on(&key(Key::Down));
        assert_eq!(surface.on(&key(Key::Char('d'))), None);
        screen(&mut surface, 100, 30);
        assert_eq!(
            surface.on(&key(Key::Char('d'))),
            Some(UiMsg::ApprovalDecide(second, false))
        );
    }

    #[test]
    fn decided_call_leaving_the_prompt_does_not_slide_the_selection_onto_the_next() {
        let mut surface = three_long_calls();
        screen(&mut surface, 100, 30);
        let mut data = surface.data.clone().unwrap();
        data.calls.remove(0);
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(serde_json::to_string(&data).unwrap()),
        );
        // The next call was never drawn as selected, so it cannot be decided yet.
        assert_eq!(surface.on(&key(Key::Char('a'))), None);
    }

    #[test]
    fn control_and_alt_modified_decision_keys_are_ignored() {
        let mut surface = surface_with_command("printf 'hello'");
        with_proposals(&mut surface, &["echo *"]);
        screen(&mut surface, 100, 30);
        for code in ['a', 'd', 'r'] {
            for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT] {
                let event = Event::Keyboard(tuirealm::event::KeyEvent {
                    code: Key::Char(code),
                    modifiers,
                });
                assert_eq!(surface.on(&event), None, "{code} with {modifiers:?}");
            }
        }
        // Shift alone is how an upper-case letter arrives.
        let shifted = Event::Keyboard(tuirealm::event::KeyEvent {
            code: Key::Char('A'),
            modifiers: KeyModifiers::SHIFT,
        });
        assert_eq!(
            surface.on(&shifted),
            Some(UiMsg::ApprovalDecide(uuid::Uuid::nil(), true))
        );
    }

    #[test]
    fn selected_call_proposals_and_footer_stay_on_screen() {
        let mut surface = three_long_calls();
        surface.attr(
            Attribute::Custom(APPROVAL_PROPOSALS_ATTR),
            AttrValue::String(
                serde_json::to_string(&vec![
                    Vec::<PermissionRule>::new(),
                    Vec::new(),
                    vec![PermissionRule::try_from("cargo test *".to_owned()).unwrap()],
                ])
                .unwrap(),
            ),
        );
        // Shorter than the three calls together, but tall enough for one call.
        let first = screen(&mut surface, 100, 30);
        assert!(first.contains("Call 1"), "{first}");

        surface.on(&key(Key::Down));
        surface.on(&key(Key::Down));
        let third = screen(&mut surface, 100, 30);
        assert!(third.contains("Call 3"), "{third}");
        assert!(third.contains("cargo test *"), "{third}");
        assert!(third.contains("R: approve and don't ask again"), "{third}");
    }

    #[test]
    fn manual_scrolling_is_not_undone_by_the_next_render() {
        let mut surface = three_long_calls();
        let _ = screen(&mut surface, 100, 24);
        surface.on(&key(Key::PageDown));
        let scrolled = screen(&mut surface, 100, 24);
        let again = screen(&mut surface, 100, 24);
        assert_eq!(scrolled, again);
        assert!(
            !scrolled.contains("Each decision takes effect"),
            "{scrolled}"
        );
    }

    #[test]
    fn long_command_is_clipped_with_view_all() {
        let mut long = surface_with_command(&numbered_command(40));
        let clipped = rendered(&long);
        assert!(
            clipped.contains("line-1\n") || clipped.contains("echo line-1"),
            "{clipped}"
        );
        assert!(clipped.contains("echo line-12"), "{clipped}");
        assert!(!clipped.contains("echo line-13"), "{clipped}");
        assert!(clipped.contains("28 more lines"), "{clipped}");
        assert!(clipped.contains("V: view all"), "{clipped}");

        // View all shows the whole command and offers to collapse it again.
        assert_eq!(long.on(&key(Key::Char('v'))), None);
        let expanded = rendered(&long);
        assert!(expanded.contains("echo line-40"), "{expanded}");
        assert!(!expanded.contains("more lines"), "{expanded}");
        assert!(expanded.contains("V: collapse"), "{expanded}");

        assert_eq!(long.on(&key(Key::Char('V'))), None);
        assert!(rendered(&long).contains("28 more lines"));
    }

    #[test]
    fn approve_enabled_while_clipped() {
        let mut long = surface_with_command(&numbered_command(40));
        with_proposals(&mut long, &["echo *"]);
        // Nothing has to be expanded or scrolled before the decision is available.
        assert!(rendered(&long).contains("more lines"));
        screen(&mut long, 100, 30);
        assert_eq!(
            long.on(&key(Key::Char('a'))),
            Some(UiMsg::ApprovalDecide(uuid::Uuid::nil(), true))
        );
        screen(&mut long, 100, 30);
        assert_eq!(
            long.on(&key(Key::Char('d'))),
            Some(UiMsg::ApprovalDecide(uuid::Uuid::nil(), false))
        );
        screen(&mut long, 100, 30);
        assert_eq!(
            long.on(&key(Key::Char('r'))),
            Some(UiMsg::ApprovalRemember(uuid::Uuid::nil()))
        );
    }

    #[test]
    fn commands_within_the_threshold_are_not_clipped() {
        let mut short = surface_with_command(&numbered_command(12));
        let text = rendered(&short);
        assert!(text.contains("echo line-12"), "{text}");
        assert!(!text.contains("more lines"), "{text}");
        assert!(!text.contains("view all"), "{text}");
        assert_eq!(short.on(&key(Key::Char('v'))), None);
        assert_eq!(rendered(&short), text, "V does nothing on a short command");
    }

    #[test]
    fn view_all_is_remembered_per_call() {
        let mut surface = surface_with_command(&numbered_command(30));
        let mut batch = surface.data.clone().unwrap();
        let mut second = batch.calls[0].clone();
        second.tool_item_id = uuid::Uuid::from_u128(2);
        batch.calls.push(second);
        surface.attr(
            Attribute::Custom(APPROVAL_SURFACE_ATTR),
            AttrValue::String(serde_json::to_string(&batch).unwrap()),
        );

        surface.on(&key(Key::Char('v')));
        let text = rendered(&surface);
        // The first call is expanded, the second (not selected, not toggled) is still clipped.
        assert_eq!(text.matches("echo line-30").count(), 1, "{text}");
        assert_eq!(text.matches("18 more lines").count(), 1, "{text}");
    }

    #[test]
    fn remember_action_hidden_without_proposals() {
        let mut undecided = surface_with_command("printf 'hello'");
        assert_eq!(undecided.on(&key(Key::Char('r'))), None);
        let text = rendered(&undecided);
        assert!(!text.contains("don't ask again"), "{text}");

        // An empty offer (a structurally rejected command) is the same as none.
        with_proposals(&mut undecided, &[]);
        assert_eq!(undecided.on(&key(Key::Char('r'))), None);
        assert!(!rendered(&undecided).contains("don't ask again"));
    }

    #[test]
    fn surface_receives_parsed_proposals() {
        let mut undecided = surface_with_command("printf 'hello'");
        with_proposals(&mut undecided, &["cargo publish *", "git push"]);
        screen(&mut undecided, 100, 30);

        assert_eq!(
            undecided.on(&key(Key::Char('r'))),
            Some(UiMsg::ApprovalRemember(uuid::Uuid::nil()))
        );
        let text = rendered(&undecided);
        assert!(text.contains("cargo publish *"), "{text}");
        assert!(text.contains("git push"), "{text}");
        assert!(
            text.contains("this session and its Subagent Runs"),
            "{text}"
        );
        assert!(text.contains("R: approve and don't ask again"), "{text}");
    }

    #[test]
    fn approval_owner_is_visible_and_sanitized() {
        let mut surface = surface_with_command("printf 'hello'");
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
        let mut surface = surface_with_command("printf 'hello'");
        let call = &mut surface.data.as_mut().unwrap().calls[0];
        call.name = "remote_action".into();
        call.request = crate::tool::ToolApproval {
            shell: None,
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
        let mut surface = surface_with_command("printf 'hello'");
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
        // A refreshed prompt with the same call keeps the warning consumed state.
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
