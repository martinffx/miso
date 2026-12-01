//! The Screen: what the UI shows and who receives keys, derived from the published Session and
//! the stores (the permissions panel, the inspector, the shown prompt, a Modal picker), never
//! stored. A prompt on screen has the keys and replaces the Composer; a Modal picker has the keys
//! and hides it.

use crate::agent::types::Session;
use crate::ui::realm::prompts::PromptHead;
use crate::ui::store::AgentStore;
use crate::ui::store::agent::prompt_head;
use crate::ui::store::ui::{UiState, config_open, inspected, modal_picker_open, permissions_open};

/// Which prompt is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptKind {
    Approval,
    Question,
    Config,
}

/// What fills the frame under the prompt band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Base {
    /// The root layout: stream, composer and footer.
    Root,
    /// A Viewed Agent's inspector.
    Inspector(uuid::Uuid),
    /// The permissions panel.
    Permissions,
}

/// Who receives keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keys {
    Composer,
    Inspector,
    Permissions,
    /// A Modal picker: Help, Agents, Models, Modes, Themes or Providers.
    Picker,
    Prompt(PromptKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Screen {
    pub base: Base,
    pub prompt: Option<PromptKind>,
    pub keys: Keys,
}

impl Screen {
    /// Whether a prompt over the root layout takes the whole frame: the layout leaves it `room`
    /// rows, fewer than it needs (`min_rows`, or the `wanted` rows if that is less), so what it
    /// asks about could not be read. Over the permissions panel or the inspector the prompt keeps
    /// its bottom band.
    pub(crate) fn prompt_fills_frame(&self, room: u16, min_rows: u16, wanted: u16) -> bool {
        self.base == Base::Root && self.prompt.is_some() && room < min_rows.min(wanted)
    }
}

/// Selector: the prompt the Agent is waiting on, a call's approval over a question. A session
/// shows its calls first, and a question only once none of its calls remain.
pub(crate) fn waiting_prompt(head: Option<&PromptHead>) -> Option<PromptKind> {
    let head = head?;
    if !head.calls.is_empty() {
        return Some(PromptKind::Approval);
    }
    head.shown_question().map(|_| PromptKind::Question)
}

/// Selector: the prompt shown over the base. What the Agent waits on comes first (the head
/// session's approvals, then its question), then the Config Prompt when it is open.
pub(crate) fn shown_prompt(head: Option<&PromptHead>, config_open: bool) -> Option<PromptKind> {
    waiting_prompt(head).or(config_open.then_some(PromptKind::Config))
}

/// Selector: the Screen for the published Session (`None` before the first publish), the child
/// the inspector views, whether the permissions panel is open, the shown prompt and whether a
/// Modal picker is open. An inspector whose child the Session no longer lists is the root.
pub(crate) fn screen(
    session: Option<&Session>,
    inspecting: Option<uuid::Uuid>,
    permissions_open: bool,
    prompt: Option<PromptKind>,
    modal_picker: bool,
) -> Screen {
    let base = match inspecting {
        Some(child) if lists_child(session, child) => Base::Inspector(child),
        _ if permissions_open => Base::Permissions,
        _ => Base::Root,
    };
    let keys = match (prompt, base) {
        (Some(kind), _) => Keys::Prompt(kind),
        (None, _) if modal_picker => Keys::Picker,
        (None, Base::Permissions) => Keys::Permissions,
        (None, Base::Inspector(_)) => Keys::Inspector,
        (None, Base::Root) => Keys::Composer,
    };
    Screen { base, prompt, keys }
}

/// Selector: the Screen the Agent Store's pinned Session and the UI Store's facts make.
pub(crate) fn current(agent: &AgentStore, ui: &UiState) -> Screen {
    let prompt = shown_prompt(prompt_head(agent.state()).as_ref(), config_open(ui));
    screen(
        agent.root(),
        inspected(ui),
        permissions_open(ui),
        prompt,
        modal_picker_open(ui),
    )
}

fn lists_child(session: Option<&Session>, child: uuid::Uuid) -> bool {
    session.is_some_and(|session| session.live().children().iter().any(|(id, _)| *id == child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::QuestionId;
    use crate::agent::question::{Question, QuestionOption, QuestionRequest};
    use crate::ui::realm::prompts::{ApprovalCall, ItemState, Owner, WaitingQuestion};

    fn call() -> (ApprovalCall, ItemState) {
        let call = ApprovalCall {
            tool_item_id: uuid::Uuid::new_v4(),
            request: crate::tool::ApprovalRequest {
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
                shell: None,
            },
        };
        (call, ItemState::Open)
    }

    fn question() -> (WaitingQuestion, ItemState) {
        let request = QuestionRequest {
            questions: vec![Question {
                id: "q".into(),
                header: None,
                question: "Choose?".into(),
                options: vec![QuestionOption {
                    label: "Yes".into(),
                    description: None,
                }],
            }],
        }
        .validated()
        .unwrap();
        let waiting = WaitingQuestion {
            id: QuestionId {
                session_id: uuid::Uuid::new_v4(),
                tool_item_id: uuid::Uuid::new_v4(),
            },
            request,
        };
        (waiting, ItemState::Open)
    }

    fn head(calls: usize, questions: usize) -> PromptHead {
        PromptHead {
            owner: Owner::Root(uuid::Uuid::new_v4()),
            calls: (0..calls).map(|_| call()).collect(),
            questions: (0..questions).map(|_| question()).collect(),
        }
    }

    #[test]
    fn the_shown_prompt_is_the_heads_approval_then_its_question_then_config() {
        let table = [
            (None, false, None),
            (None, true, Some(PromptKind::Config)),
            (Some(head(1, 0)), false, Some(PromptKind::Approval)),
            // An approval arriving while Config is open takes the band.
            (Some(head(1, 0)), true, Some(PromptKind::Approval)),
            (Some(head(0, 1)), true, Some(PromptKind::Question)),
            // A session shows its calls first, then its questions.
            (Some(head(1, 1)), false, Some(PromptKind::Approval)),
            (Some(head(0, 0)), true, Some(PromptKind::Config)),
        ];
        for (head, config_open, expected) in table {
            assert_eq!(
                shown_prompt(head.as_ref(), config_open),
                expected,
                "{head:?} config_open={config_open}"
            );
        }
    }

    #[test]
    fn nothing_open_is_the_root_with_the_composer_keys() {
        let screen = screen(None, None, false, None, false);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.prompt, None);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_prompt_has_the_keys_over_any_base() {
        let approval = Some(PromptKind::Approval);
        assert_eq!(
            screen(None, None, false, approval, false).keys,
            Keys::Prompt(PromptKind::Approval)
        );
        assert_eq!(screen(None, None, false, None, false).keys, Keys::Composer);
    }

    #[test]
    fn a_question_over_an_open_permissions_panel_is_one_screen() {
        let screen = screen(None, None, true, Some(PromptKind::Question), false);
        assert_eq!(screen.base, Base::Permissions);
        assert_eq!(screen.prompt, Some(PromptKind::Question));
        assert_eq!(screen.keys, Keys::Prompt(PromptKind::Question));
    }

    #[test]
    fn a_modal_picker_has_the_keys_unless_a_prompt_does() {
        let picker = screen(None, None, false, None, true);
        assert_eq!(picker.base, Base::Root);
        assert_eq!(picker.keys, Keys::Picker);

        let prompt = Some(PromptKind::Approval);
        assert_eq!(
            screen(None, None, false, prompt, true).keys,
            Keys::Prompt(PromptKind::Approval)
        );
    }

    #[test]
    fn an_inspector_whose_child_is_not_listed_is_the_root() {
        let screen = screen(None, Some(uuid::Uuid::new_v4()), false, None, false);
        assert_eq!(screen.base, Base::Root);
        assert_eq!(screen.keys, Keys::Composer);
    }

    #[test]
    fn a_prompt_over_the_root_fills_a_squeezed_frame() {
        for kind in [PromptKind::Approval, PromptKind::Question] {
            let prompt = Some(kind);
            let root = screen(None, None, false, prompt, false);
            assert!(root.prompt_fills_frame(3, 4, 8));
            assert!(!root.prompt_fills_frame(4, 4, 8));
            assert!(
                !screen(None, None, true, prompt, false).prompt_fills_frame(0, 4, 8),
                "keeps its bottom band"
            );
        }
        assert!(!screen(None, None, false, None, false).prompt_fills_frame(0, 4, 0));
    }
}
