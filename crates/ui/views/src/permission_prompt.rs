//! The permission prompt: one tab per call waiting for approval, drawn by the shared
//! [`PromptPanel`].
//!
//! The adapter selects the head's [`ApprovalCall`]s from the Agent Store and turns them into tabs
//! when they change, maps a committed option to a [`Decision`], parses the note and sends the
//! decision through the Agent Store, which marks the call sent once it leaves.

use crate::layout::Measure;
use std::collections::{HashMap, HashSet};

use super::prompt::{
    BodyLine, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState, body_text_width,
    wrap_to_width,
};
use crate::interrupt::{InterruptSource, Interrupter};
use crate::types::UiMsg;
use miso_core::mcp_permissions::McpRule;
use miso_core::protocol::Decision;
use miso_core::tool::{ApprovalSubject, McpApproval};
use miso_core::types::{ApprovalNote, ItemId};
use miso_ui_components::text::{self, approval_text, escaped_line};
use miso_ui_store::agent::{ApprovalCall, ItemState, Owner};
use miso_ui_store::agent::{prompt_head, session_label, sessions_waiting};
use miso_ui_store::ui::{active_theme, keymap};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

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
    // An MCP call offers a rule only when the exact one can be made.
    let offers_rules = match &call.request.subject {
        ApprovalSubject::Shell(shell) => !shell.offer.is_empty(),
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

/// The most characters of a tool name the prompt shows. The server chooses the name, so a long
/// one must not become pages of required reading.
const TOOL_NAME_CHARS: usize = 128;

/// A tool name on one line, cut with an ellipsis past [`TOOL_NAME_CHARS`].
fn shown_tool(tool: &str) -> String {
    let line = escaped_line(tool);
    match line.char_indices().nth(TOOL_NAME_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// The pretty JSON of a call's arguments, cleaned, as logical lines. JSON escapes a newline or a
/// control character inside a string, so one value stays on its line.
fn argument_lines(arguments: &serde_json::Value) -> Vec<String> {
    approval_text(&format!("{arguments:#}"))
        .split('\n')
        .map(str::to_owned)
        .collect()
}

/// What the prompt last turned into tabs: the head's owner and calls and the waiting count.
type External = Vec<(miso_core::types::ExternalPermission, ItemState)>;
type Pushed = (Owner, Vec<(ApprovalCall, ItemState)>, usize, External);

pub struct PermissionPrompt {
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
    pub fn new(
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
        self.panel.follow_style(&self.ui);
        let (pushed, label) = {
            let agent = self.agent.borrow();
            let state = agent.state();
            let Some(head) = prompt_head(state)
                .filter(|head| !head.calls.is_empty() || !head.external.is_empty())
            else {
                return;
            };
            let pushed = (
                head.owner,
                head.calls,
                sessions_waiting(state),
                head.external,
            );
            if self.pushed.as_ref() == Some(&pushed) {
                return;
            }
            let label = match pushed.0 {
                Owner::Root(_) => None,
                Owner::Child(id) => Some(session_label(state, id).unwrap_or("Subagent").to_owned()),
            };
            (pushed, label)
        };
        if pushed.3.is_empty() {
            self.panel.reset_footer();
            self.set_calls(label.as_deref(), pushed.2, &pushed.1);
        } else {
            let agent = self.agent.borrow();
            let profile = agent.root().and_then(|root| {
                let owner = match pushed.0 {
                    Owner::Root(_) => root,
                    Owner::Child(id) => agent.copies().get(id)?,
                };
                Some(owner.settings().model.provider())
            });
            let chip = format!(
                "{} CLI",
                profile.map_or_else(|| "External".into(), |id| escaped_line(id.as_str()))
            );
            let chip = if let Some(owner) = label {
                format!("{} · {chip}", escaped_line(&owner))
            } else {
                chip
            };
            let tabs = pushed
                .3
                .iter()
                .map(|(request, state)| Self::external_tab(request, *state))
                .collect();
            self.calls.clear();
            self.arguments.clear();
            // The CLI accepts only its own option ids. No note or Miso rule is sent.
            self.panel.close_editor();
            self.panel
                .set_footers("Enter choose · Esc cancel", "↑↓ scroll · Esc cancel");
            self.panel.set_tabs(chip, tabs);
        }
        self.pushed = Some(pushed);
    }

    fn external_tab(
        request: &miso_core::types::ExternalPermission,
        state: ItemState,
    ) -> PromptTab<ItemId> {
        use miso_core::types::ExternalChoice;
        let title = escaped_line(&request.title);
        PromptTab {
            key: request.id,
            label: text::ellipsize(&title, TAB_LABEL_CELLS),
            banner: Some("CLI controls execution".into()),
            body: vec![BodyLine::strong(title)],
            required_lines: 1,
            options: request
                .options
                .iter()
                .map(|option| PromptOption {
                    label: escaped_line(&option.name),
                    description: match option.kind {
                        ExternalChoice::AllowAlways => Some("Always allow in this CLI".into()),
                        ExternalChoice::RejectAlways => Some("Always reject in this CLI".into()),
                        ExternalChoice::AllowOnce | ExternalChoice::RejectOnce => None,
                    },
                })
                .collect(),
            state: match state {
                ItemState::Open => TabState::Open,
                ItemState::Sent => TabState::Sent,
            },
        }
    }

    /// Shows `calls` of the Subagent named `owner` (none for the main session), the first of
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
            .chain(owner.map(escaped_line))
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
            return text::ellipsize(
                &escaped_line(&format!("{}/{}", mcp.server, mcp.tool)),
                TAB_LABEL_CELLS,
            );
        }
        let Some(command) = command(call) else {
            return approval_text(&call.request.title);
        };
        let sanitized = approval_text(command);
        text::ellipsize(
            sanitized.split('\n').next().unwrap_or_default(),
            TAB_LABEL_CELLS,
        )
    }

    fn tab(&self, call: &ApprovalCall, state: ItemState) -> PromptTab<ItemId> {
        let options = choices(call)
            .into_iter()
            .map(|choice| match choice {
                Choice::RunOnce => PromptOption {
                    label: "Allow once".into(),
                    description: None,
                },
                Choice::AlwaysAllow => PromptOption {
                    label: "Always allow".into(),
                    description: Some(format!(
                        "Also allows {}, here and in Subagents",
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

    /// The model's reason for asking for full access, if this call does.
    fn full_access_reason(call: &ApprovalCall) -> Option<&str> {
        call.request
            .subject
            .shell()
            .and_then(|shell| shell.justification.as_deref())
            .map(|justification| justification.as_str())
    }

    /// The rules "Always allow" stores, shown beside that option.
    fn offered_rules(call: &ApprovalCall) -> Vec<String> {
        match &call.request.subject {
            ApprovalSubject::Shell(shell) => shell
                .offer
                .iter()
                .map(|rule| approval_text(&rule.to_string()))
                .collect(),
            ApprovalSubject::Mcp(mcp) => McpRule::exact(&mcp.server, &mcp.tool)
                .iter()
                .map(|rule| escaped_line(&rule.to_string()))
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
            let text = format!("Escalated: {}", approval_text(reason.as_str()));
            required_lines += text.split('\n').count();
            lines.push(BodyLine::muted(text));
        }
        if let ApprovalSubject::Mcp(mcp) = &call.request.subject {
            self.push_mcp_body(call.tool_item_id, mcp, &mut lines, &mut required_lines);
            return (lines, required_lines);
        }
        let Some(command) = command(call) else {
            let title = approval_text(&call.request.title);
            let details = approval_text(&call.request.details.to_string());
            required_lines += title.split('\n').count() + details.split('\n').count();
            lines.push(BodyLine::strong(title));
            lines.push(BodyLine::strong(details));
            return (lines, required_lines);
        };
        if let Some(reason) = Self::full_access_reason(call) {
            let reason = format!("Reason: {}", approval_text(reason));
            required_lines += reason.split('\n').count() + 1;
            lines.push(BodyLine::strong(reason));
            lines.push(BodyLine::strong("Needs: full access to your machine"));
        }
        let command_lines: Vec<String> = approval_text(command)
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
            approval_text(details["workspace_root"].as_str().unwrap_or_default())
        )));
        lines.push(BodyLine::muted(format!(
            "Shell: {} -c",
            approval_text(details["shell"].as_str().unwrap_or_default())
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
            approval_text(command(call)?).split('\n').count() > COMMAND_CLIP_LINES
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
                if key.code == Key::Esc
                    && self.pushed.as_ref().is_some_and(|head| !head.3.is_empty())
                {
                    if self.panel.is_drawn()
                        && let Some(id) = self.panel.selected()
                        && self.agent.borrow_mut().answer_external(id, None)
                    {
                        self.sync();
                    }
                    return;
                }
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
        if let Some((request, _)) = self
            .pushed
            .as_ref()
            .and_then(|head| head.3.iter().find(|(request, _)| request.id == id))
        {
            if let Some(choice) = request.options.get(option) {
                self.agent
                    .borrow_mut()
                    .answer_external(id, Some(choice.id.clone()));
                self.sync();
            }
            return;
        }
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_dwell(&mut self, dwell: std::time::Duration) {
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
        if crate::footer_selection::dismiss(&self.ui, event) {
            return None;
        }
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
