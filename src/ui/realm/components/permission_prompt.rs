//! The permission prompt: one tab per call waiting for approval, drawn by the shared
//! [`PromptPanel`].
//!
//! The adapter selects the head's [`ApprovalCall`]s from the Agent Store and turns them into tabs
//! when they change, maps a committed option to a [`Decision`], parses the note and sends the
//! decision through the Agent Store, which marks the call sent once it leaves.

use crate::ui::realm::layout::Measure;
use std::collections::{HashMap, HashSet};

use super::prompt::{
    BodyLine, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState, body_text_width,
    wrap_to_width,
};
use crate::agent::mcp_permissions::McpRule;
use crate::agent::protocol::Decision;
use crate::agent::types::{ApprovalNote, ItemId};
use crate::tool::{ApprovalSubject, McpApproval};
use crate::ui::realm::interrupt::{InterruptSource, Interrupter};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{ApprovalCall, ItemState, Owner};
use crate::ui::store::agent::{prompt_head, session_label, sessions_waiting};
use crate::ui::store::ui::{active_theme, keymap};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::text::sanitize_terminal_text;
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Lines of a command shown before the rest is folded behind "view all". Approving never waits
/// on viewing the rest.
const COMMAND_CLIP_LINES: usize = 12;

/// The width assumed until a draw has measured the prompt.
const DEFAULT_WIDTH: u16 = 80;

/// Widest tab label, in cells, before it is cut with `…`.
const TAB_LABEL_CELLS: usize = 24;

/// What a numbered option does. The options a call shows depend on whether it offers rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    RunOnce,
    AlwaysAllow,
    Deny,
}

fn choices(call: &ApprovalCall) -> Vec<Choice> {
    // An Unsandboxed Request is the user's alone to approve, once: it never offers a rule. An MCP
    // call offers one only when the exact rule can be made.
    let offers_rules = match &call.request.subject {
        ApprovalSubject::Shell(shell) => !shell.user_only() && !shell.offer.is_empty(),
        ApprovalSubject::Mcp(mcp) => McpRule::exact(&mcp.server, &mcp.tool).is_some(),
        ApprovalSubject::Other => false,
    };
    let mut choices = vec![Choice::RunOnce];
    if offers_rules {
        choices.push(Choice::AlwaysAllow);
    }
    choices.push(Choice::Deny);
    choices
}

fn command(call: &ApprovalCall) -> Option<&str> {
    call.request
        .subject
        .shell()
        .map(|shell| shell.command.as_str())
}

/// Text from a server or the model on one line: cleaned, with a newline shown as `\n`, so it
/// cannot draw a line that looks like another field.
fn one_line(text: &str) -> String {
    sanitize_terminal_text(text).replace('\n', "\\n")
}

/// The most characters of a tool name the prompt shows. The server chooses the name, so a long
/// one must not become pages of required reading.
const TOOL_NAME_CHARS: usize = 128;

/// A tool name on one line, cut with an ellipsis past [`TOOL_NAME_CHARS`].
fn shown_tool(tool: &str) -> String {
    let line = one_line(tool);
    match line.char_indices().nth(TOOL_NAME_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// The pretty JSON of a call's arguments, cleaned, as logical lines. JSON escapes a newline or a
/// control character inside a string, so one value stays on its line.
fn argument_lines(arguments: &serde_json::Value) -> Vec<String> {
    sanitize_terminal_text(&format!("{arguments:#}"))
        .split('\n')
        .map(str::to_owned)
        .collect()
}

/// What the prompt last turned into tabs: the head's owner and calls and the waiting count.
type Pushed = (Owner, Vec<(ApprovalCall, ItemState)>, usize);

pub(crate) struct PermissionPrompt {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    interrupter: Interrupter,
    panel: PromptPanel<ItemId>,
    /// The head `sync` last turned into tabs, so a republish of the same head changes nothing.
    pushed: Option<Pushed>,
    chip: String,
    calls: Vec<(ApprovalCall, ItemState)>,
    /// Calls whose full command or arguments the user chose to view.
    expanded: HashSet<ItemId>,
    /// The cleaned argument lines of each waiting MCP call, built once when the call arrives.
    arguments: HashMap<ItemId, Vec<String>>,
    /// The width the prompt was last measured at, which decides where arguments fold.
    width: u16,
}

impl PermissionPrompt {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        clock: super::prompt::Clock,
        interrupter: Interrupter,
    ) -> Self {
        let (active, keymap) = {
            let ui = ui.borrow();
            (ui.select(active_theme), ui.select(keymap))
        };
        Self {
            agent,
            ui,
            interrupter,
            panel: PromptPanel::new(active, clock).with_keymap(keymap),
            pushed: None,
            chip: String::new(),
            calls: Vec::new(),
            expanded: HashSet::new(),
            arguments: HashMap::new(),
            width: DEFAULT_WIDTH,
        }
    }

    /// Follows the stores: the theme, and the head's calls when they differ from the last ones
    /// shown. A head of questions, or none, leaves the tabs as they are.
    fn sync(&mut self) {
        let active = self.ui.borrow().select(active_theme);
        self.panel.follow_theme(active);
        let (pushed, label) = {
            let agent = self.agent.borrow();
            let state = agent.state();
            let Some(head) = prompt_head(state).filter(|head| !head.calls.is_empty()) else {
                return;
            };
            let pushed = (head.owner, head.calls, sessions_waiting(state));
            if self.pushed.as_ref() == Some(&pushed) {
                return;
            }
            let label = match pushed.0 {
                Owner::Root(_) => None,
                Owner::Child(id) => Some(session_label(state, id).unwrap_or("Subagent").to_owned()),
            };
            (pushed, label)
        };
        self.set_calls(label.as_deref(), pushed.2, &pushed.1);
        self.pushed = Some(pushed);
    }

    /// Shows `calls` of the Subagent Run named `owner` (none for the main session), the first of
    /// `waiting` sessions waiting. Drafts of calls that are still listed are kept.
    fn set_calls(
        &mut self,
        owner: Option<&str>,
        waiting: usize,
        calls: &[(ApprovalCall, ItemState)],
    ) {
        let waiting_place = (waiting > 1).then(|| format!("1 of {waiting}"));
        self.chip = ["Approve".to_owned()]
            .into_iter()
            .chain(owner.map(str::to_owned))
            .chain(waiting_place)
            .collect::<Vec<_>>()
            .join(" · ");
        self.calls = calls.to_vec();
        let ids: HashSet<ItemId> = self
            .calls
            .iter()
            .map(|(call, _)| call.tool_item_id)
            .collect();
        self.expanded.retain(|id| ids.contains(id));
        self.arguments.retain(|id, _| ids.contains(id));
        for (call, _) in &self.calls {
            if let ApprovalSubject::Mcp(mcp) = &call.request.subject {
                self.arguments
                    .entry(call.tool_item_id)
                    .or_insert_with(|| argument_lines(&mcp.arguments));
            }
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        let tabs = self
            .calls
            .iter()
            .map(|(call, state)| self.tab(call, *state))
            .collect();
        self.panel.set_tabs(self.chip.clone(), tabs);
    }

    /// The tab label: the command's first line, or an MCP call's `server/tool`, so the tabs tell
    /// calls apart; any other call keeps its title.
    fn label(call: &ApprovalCall) -> String {
        if let ApprovalSubject::Mcp(mcp) = &call.request.subject {
            return Self::cut_label(&one_line(&format!("{}/{}", mcp.server, mcp.tool)));
        }
        let Some(command) = command(call) else {
            return sanitize_terminal_text(&call.request.title);
        };
        let sanitized = sanitize_terminal_text(command);
        Self::cut_label(sanitized.split('\n').next().unwrap_or_default())
    }

    fn cut_label(first: &str) -> String {
        if first.width() <= TAB_LABEL_CELLS {
            return first.to_owned();
        }
        let mut label = String::new();
        let mut cells = 0;
        for ch in first.chars() {
            let width = ch.width().unwrap_or(0);
            if cells + width > TAB_LABEL_CELLS - 1 {
                break;
            }
            cells += width;
            label.push(ch);
        }
        label.push('…');
        label
    }

    fn tab(&self, call: &ApprovalCall, state: ItemState) -> PromptTab<ItemId> {
        let options = choices(call)
            .into_iter()
            .map(|choice| match choice {
                Choice::RunOnce => PromptOption {
                    label: if Self::unsandboxed_reason(call).is_some() {
                        "Run unsandboxed"
                    } else {
                        "Run once"
                    }
                    .into(),
                    description: None,
                },
                Choice::AlwaysAllow => PromptOption {
                    label: "Run and always allow".into(),
                    description: Some(format!(
                        "Also allows {}, here and in Subagent Runs",
                        Self::offered_rules(call).join(", ")
                    )),
                },
                Choice::Deny => PromptOption {
                    label: "Deny".into(),
                    description: None,
                },
            })
            .collect();
        let (body, required_lines) = self.body(call);
        PromptTab {
            key: call.tool_item_id,
            label: Self::label(call),
            banner: None,
            body,
            required_lines,
            options,
            state: match state {
                ItemState::Open => TabState::Open,
                ItemState::Sent => TabState::Sent,
            },
        }
    }

    /// The model's reason for an Unsandboxed Request, if this call is one.
    fn unsandboxed_reason(call: &ApprovalCall) -> Option<&str> {
        call.request
            .subject
            .shell()
            .and_then(|shell| shell.justification.as_deref())
            .map(|justification| justification.as_str())
    }

    /// The rules "Run and always allow" stores, shown beside that option.
    fn offered_rules(call: &ApprovalCall) -> Vec<String> {
        match &call.request.subject {
            ApprovalSubject::Shell(shell) => shell
                .offer
                .iter()
                .map(|rule| sanitize_terminal_text(&rule.to_string()))
                .collect(),
            ApprovalSubject::Mcp(mcp) => McpRule::exact(&mcp.server, &mcp.tool)
                .iter()
                .map(|rule| one_line(&rule.to_string()))
                .collect(),
            ApprovalSubject::Other => Vec::new(),
        }
    }

    /// The body lines and how many of its leading lines identify the call: the escalation reason
    /// (if escalated) plus the command as far as it is shown, or all of a non-shell call's text.
    fn body(&self, call: &ApprovalCall) -> (Vec<BodyLine>, usize) {
        let mut lines = Vec::new();
        let mut required_lines = 0;
        if let Some(reason) = &call.escalation_reason {
            let text = format!("Escalated: {}", sanitize_terminal_text(reason.as_str()));
            required_lines += text.split('\n').count();
            lines.push(BodyLine::muted(text));
        }
        if let ApprovalSubject::Mcp(mcp) = &call.request.subject {
            self.push_mcp_body(call.tool_item_id, mcp, &mut lines, &mut required_lines);
            return (lines, required_lines);
        }
        let Some(command) = command(call) else {
            let title = sanitize_terminal_text(&call.request.title);
            let details = sanitize_terminal_text(&call.request.details.to_string());
            required_lines += title.split('\n').count() + details.split('\n').count();
            lines.push(BodyLine::strong(title));
            lines.push(BodyLine::strong(details));
            return (lines, required_lines);
        };
        if let Some(reason) = Self::unsandboxed_reason(call) {
            let reason = format!("Reason: {}", sanitize_terminal_text(reason));
            required_lines += 1 + reason.split('\n').count();
            lines.push(BodyLine::strong("Run unsandboxed"));
            lines.push(BodyLine::strong(reason));
        }
        let command_lines: Vec<String> = sanitize_terminal_text(command)
            .split('\n')
            .enumerate()
            .map(|(index, line)| format!("{} {line}", if index == 0 { "$" } else { " " }))
            .collect();
        // review-decision: lines past the 12th of a command are announced ("N more lines, press V")
        // but not required reading — the clip keeps the prompt usable. Reconsider if commands over
        // 12 lines become common.
        let long = command_lines.len() > COMMAND_CLIP_LINES;
        let clipped = long && !self.expanded.contains(&call.tool_item_id);
        let shown = if clipped {
            &command_lines[..COMMAND_CLIP_LINES]
        } else {
            &command_lines[..]
        };
        lines.extend(shown.iter().cloned().map(BodyLine::strong));
        required_lines += shown.len();
        if long {
            lines.push(BodyLine::muted(if clipped {
                format!(
                    "  {} more lines · V to view all",
                    command_lines.len() - COMMAND_CLIP_LINES
                )
            } else {
                "  showing all lines · V to collapse".to_owned()
            }));
            required_lines += 1;
        }
        if command.contains('\t') {
            lines.push(BodyLine::muted("Tabs shown as spaces"));
            required_lines += 1;
        }
        let details = &call.request.details;
        lines.push(BodyLine::muted(format!(
            "Timeout: {} ms",
            details["timeout_ms"]
        )));
        lines.push(BodyLine::muted(format!(
            "Workspace Root: {}",
            sanitize_terminal_text(details["workspace_root"].as_str().unwrap_or_default())
        )));
        lines.push(BodyLine::muted(format!(
            "Shell: {} -c",
            sanitize_terminal_text(details["shell"].as_str().unwrap_or_default())
        )));
        (lines, required_lines)
    }

    /// The server, the tool and the arguments of an MCP call. The arguments are clipped to
    /// [`COMMAND_CLIP_LINES`] drawn rows, so one long value cannot push the rest off the prompt.
    /// Like a command, the rows past the clip are announced but not required reading.
    fn push_mcp_body(
        &self,
        id: ItemId,
        mcp: &McpApproval,
        lines: &mut Vec<BodyLine>,
        required_lines: &mut usize,
    ) {
        lines.push(BodyLine::strong(format!("Server: {}", mcp.server)));
        lines.push(BodyLine::strong(format!("Tool: {}", shown_tool(&mcp.tool))));
        lines.push(BodyLine::muted("Arguments:"));
        *required_lines += 3;
        let all = self.arguments.get(&id).map_or(&[][..], Vec::as_slice);
        let rows = self.argument_rows(id);
        let long = rows.len() > COMMAND_CLIP_LINES;
        let clipped = long && !self.expanded.contains(&id);
        if clipped {
            lines.extend(
                rows[..COMMAND_CLIP_LINES]
                    .iter()
                    .cloned()
                    .map(BodyLine::strong),
            );
            *required_lines += COMMAND_CLIP_LINES;
        } else {
            lines.extend(all.iter().cloned().map(BodyLine::strong));
            *required_lines += all.len();
        }
        if long {
            lines.push(BodyLine::muted(if clipped {
                format!(
                    "  {} more rows · V to view all",
                    rows.len() - COMMAND_CLIP_LINES
                )
            } else {
                "  showing all rows · V to collapse".to_owned()
            }));
            *required_lines += 1;
        }
    }

    /// The argument lines of call `id` as the panel draws them at the measured width.
    fn argument_rows(&self, id: ItemId) -> Vec<String> {
        let width = body_text_width(self.width);
        self.arguments
            .get(&id)
            .into_iter()
            .flatten()
            .flat_map(|line| wrap_to_width(line, width))
            .collect()
    }

    /// Follows the width the prompt is drawn at: an MCP call's arguments fold by drawn rows, so
    /// a new width can move the fold.
    fn fit_width(&mut self, width: u16) {
        if width == self.width {
            return;
        }
        self.width = width;
        if !self.arguments.is_empty() {
            self.refresh();
        }
    }

    /// The call whose command or arguments `V` would fold or unfold, if long enough to be clipped.
    fn foldable(&self) -> Option<ItemId> {
        let id = self.panel.selected()?;
        let (call, _) = self
            .calls
            .iter()
            .find(|(call, _)| call.tool_item_id == id)?;
        let long = if matches!(call.request.subject, ApprovalSubject::Mcp(_)) {
            self.argument_rows(id).len() > COMMAND_CLIP_LINES
        } else {
            sanitize_terminal_text(command(call)?).split('\n').count() > COMMAND_CLIP_LINES
        };
        long.then_some(id)
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        self.sync();
        let toggles = matches!(key.code, Key::Char('v' | 'V'))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && !self.panel.is_editing();
        if toggles && let Some(id) = self.foldable() {
            if !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            self.refresh();
            return;
        }
        let Some(outcome) = self.panel.on_key(key) else {
            return;
        };
        match outcome {
            PanelOutcome::Commit { key, option, note } => self.decide(key, option, &note),
            PanelOutcome::Interrupt => {
                let source = if key.code == Key::Esc {
                    InterruptSource::Esc
                } else {
                    InterruptSource::CtrlC
                };
                self.interrupter.press(source, self.panel.is_drawn());
            }
        }
    }

    fn decide(&mut self, id: ItemId, option: usize, note: &str) {
        let Some((call, _)) = self.calls.iter().find(|(call, _)| call.tool_item_id == id) else {
            return;
        };
        let Some(&choice) = choices(call).get(option) else {
            return;
        };
        // The editor enforces the length limit, so only a blank note fails to parse.
        let note = ApprovalNote::parse(note).ok();
        let decision = match choice {
            Choice::RunOnce => Decision::Approve { note },
            Choice::AlwaysAllow => Decision::Remember { note },
            Choice::Deny => Decision::Deny { note },
        };
        // The Agent Store takes only an open call of the head and marks it sent.
        self.agent.borrow_mut().decide(id, decision);
        self.sync();
    }

    #[cfg(test)]
    pub(crate) fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }

    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.panel.set_dwell(std::time::Duration::ZERO);
        self
    }
}

impl Measure for PermissionPrompt {
    /// A prompt opened since the last call is rebuilt first, so the frame it opens in measures
    /// the fresh panel.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.fit_width(width);
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for PermissionPrompt {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.fit_width(area.width);
        self.sync();
        self.panel.view(frame, area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for PermissionPrompt {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
