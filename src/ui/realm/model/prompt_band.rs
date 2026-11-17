//! The prompt band's owner: the three prompts that can sit above the composer (approval,
//! question, Config Prompt), which one is on screen and the rows it wants.
//!
//! The Model tells it what to show, asks what to do about a decision, a reply or an interrupt,
//! and acts on what comes back (closing the picker, collapsing the checklist, moving focus). The
//! precedence between the prompts and the rule that a prompt must have been drawn before it can
//! decide live here and nowhere else.

use crate::agent::protocol::{Command, Decision, QuestionId};
use crate::agent::types::ItemId;
use crate::ui::realm::components::config_prompt::ConfigPrompt;
use crate::ui::realm::components::permission_prompt::PermissionPrompt;
use crate::ui::realm::components::question_prompt::QuestionPrompt;
use crate::ui::realm::prompts::{ApprovalCall, ItemState, Owner, PromptHead, WaitingQuestion};
use crate::ui::store::Shared;
use crate::ui::store::screen::{PromptBand, PromptKind};
use crate::ui::theme::UiTheme;

/// What the prompt above the composer is asked to show.
pub(super) enum Shown {
    Calls(Owner, Vec<(ApprovalCall, ItemState)>),
    Question(WaitingQuestion, ItemState),
}

/// What an approval or a question holds: never both, never half of each.
enum Held {
    Nothing,
    Calls(Owner, Vec<(ApprovalCall, ItemState)>),
    Question(QuestionId, ItemState),
}

/// What the Model does after the band was told to show something.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BandChange {
    /// Nothing is shown now; `refocus` when an approval or a question was on screen before.
    Hidden { refocus: bool },
    /// A prompt is shown. It replaces the composer, so a picker has nothing to offer
    /// (`closes_picker`); a new approval resets the checklist to its compact view
    /// (`collapses_checklist`). Focus moves either way.
    Shown {
        closes_picker: bool,
        collapses_checklist: bool,
    },
}

/// What an interrupt means for the band.
#[derive(Debug, PartialEq)]
pub(super) enum Interrupt {
    /// The key is not the band's: it means what the composer's interrupt means.
    NotMine,
    /// The band took the key and there is nothing to send.
    Handled,
    /// The key cancels the turn of the prompt's own session.
    Cancel(Command),
    /// The key denies each of these waiting calls of a Subagent Run.
    Deny(Vec<ItemId>),
}

pub(super) struct Band {
    permission: Shared<PermissionPrompt>,
    question: Shared<QuestionPrompt>,
    config: Option<Shared<ConfigPrompt>>,
    held: Held,
    /// The prompt on screen and the rows it wants, so the layout need not wrap its body again.
    /// A change of kind forgets the rows.
    band: Option<PromptBand>,
}

impl Band {
    pub(super) fn new(permission: PermissionPrompt, question: QuestionPrompt) -> Self {
        Self {
            permission: Shared::new(permission),
            question: Shared::new(question),
            config: None,
            held: Held::Nothing,
            band: None,
        }
    }

    pub(super) fn permission_handle(&self) -> Shared<PermissionPrompt> {
        self.permission.clone()
    }

    pub(super) fn question_handle(&self) -> Shared<QuestionPrompt> {
        self.question.clone()
    }

    /// Shows `next`, or hides whatever is shown when it is `None`. `label` names a Subagent
    /// Run's session for the chip; `waiting` is how many sessions wait.
    pub(super) fn show(
        &mut self,
        next: Option<Shown>,
        label: impl FnOnce(uuid::Uuid) -> String,
        waiting: usize,
    ) -> BandChange {
        let was_active = self.prompt_active();
        let was_approval = self.approval_active();
        match next {
            None => {
                self.held = Held::Nothing;
                BandChange::Hidden {
                    refocus: was_active,
                }
            }
            Some(Shown::Calls(owner, calls)) => {
                let label = match owner {
                    Owner::Root(_) => None,
                    Owner::Child(id) => Some(label(id)),
                };
                self.permission
                    .borrow_mut()
                    .set_calls(label.as_deref(), waiting, &calls);
                self.held = Held::Calls(owner, calls);
                BandChange::Shown {
                    closes_picker: !was_active,
                    collapses_checklist: !was_approval,
                }
            }
            Some(Shown::Question(question, state)) => {
                self.question.borrow_mut().set_question(&question, state);
                self.held = Held::Question(question.id, state);
                BandChange::Shown {
                    closes_picker: !was_active,
                    collapses_checklist: false,
                }
            }
        }
    }

    /// The command that carries the user's `decision` for call `id`, scoped to the session that
    /// owns the prompt on screen; `None` unless that call is waiting for one.
    pub(super) fn decide(&self, id: ItemId, decision: Decision) -> Option<Command> {
        let Held::Calls(owner, calls) = &self.held else {
            return None;
        };
        let waiting = calls
            .iter()
            .any(|(call, state)| call.tool_item_id == id && *state == ItemState::Open);
        waiting.then(|| {
            scoped_to(
                *owner,
                Command::ToolApproval {
                    tool_item_id: id,
                    decision,
                },
            )
        })
    }

    /// Whether a reply to question `id` can go to the agent: it is on screen and not yet sent.
    pub(super) fn accepts_reply(&self, id: QuestionId) -> bool {
        matches!(self.held, Held::Question(shown, ItemState::Open) if shown == id)
    }

    /// Offers question `id` again with `error`, keeping what the user answered. Whether it is the
    /// question on screen (when it is not, the Model tells the user why).
    pub(super) fn fail_question(&mut self, id: QuestionId, error: &str) -> bool {
        self.question.borrow_mut().fail(&id, error);
        matches!(self.held, Held::Question(shown, _) if shown == id)
    }

    /// What an interrupt does while a prompt is on screen. A prompt that has the keyboard but
    /// was never drawn did not get this key on purpose, so it is not the band's.
    pub(super) fn interrupt(&self, head: Option<&PromptHead>) -> Interrupt {
        if !(self.prompt_active() && self.drawn()) {
            return Interrupt::NotMine;
        }
        // Every call of a child is already decided and its decisions are on their way: a
        // repeated Esc must neither send them again nor fall through and cancel the root's turn.
        if let Some(head) = head
            && matches!(head.owner, Owner::Child(_))
            && head.has_sent()
            && !head
                .calls
                .iter()
                .any(|(_, state)| *state == ItemState::Open)
        {
            return Interrupt::Handled;
        }
        let Held::Calls(owner, calls) = &self.held else {
            return Interrupt::NotMine;
        };
        match owner {
            Owner::Root(_) => Interrupt::Cancel(scoped_to(*owner, Command::Cancel)),
            // A child's prompt: deny every waiting call rather than cancelling the child.
            // Stopping a child remains available only from its own inspector (Ctrl-C there).
            Owner::Child(_) => Interrupt::Deny(
                calls
                    .iter()
                    .filter(|(_, state)| *state == ItemState::Open)
                    .map(|(call, _)| call.tool_item_id)
                    .collect(),
            ),
        }
    }

    /// Whether the Config Prompt is open.
    pub(super) fn config_open(&self) -> bool {
        self.config.is_some()
    }

    /// Hands the open Config Prompt fresh providers.
    pub(super) fn set_config_providers(
        &self,
        providers: Vec<crate::agent::protocol::ProviderEntry>,
    ) {
        if let Some(config) = &self.config {
            config.borrow_mut().set_providers(providers);
        }
    }

    pub(super) fn open_config(&mut self, prompt: Shared<ConfigPrompt>) {
        self.config = Some(prompt);
    }

    pub(super) fn close_config(&mut self) {
        self.config = None;
    }

    /// The kind on screen: a question over an approval over the Config Prompt.
    pub(super) fn kind(&self) -> Option<PromptKind> {
        match self.held {
            Held::Question(..) => Some(PromptKind::Question),
            Held::Calls(..) => Some(PromptKind::Approval),
            Held::Nothing => self.config.as_ref().map(|_| PromptKind::Config),
        }
    }

    /// The band for the Screen: its kind and the rows last published.
    pub(super) fn band(&self) -> Option<PromptBand> {
        self.band
    }

    /// The rows last published, for the layout.
    pub(super) fn published_rows(&self) -> Option<u16> {
        self.band.map(|band| band.rows)
    }

    /// Follows the prompt on screen: a change of kind forgets the rows, and none drops the band.
    pub(super) fn sync(&mut self) {
        self.band = match (self.kind(), self.band) {
            (Some(kind), Some(band)) if band.kind == kind => Some(band),
            (Some(kind), _) => Some(PromptBand { kind, rows: 0 }),
            (None, _) => None,
        };
    }

    /// Records the rows the prompt on screen wants at `width`. Wrapping a prompt's body is the
    /// costly part of the Screen, so the Model runs this once a frame before the draw.
    pub(super) fn publish_rows(&mut self, width: u16) {
        if self.band.is_none() {
            return;
        }
        if let Some(config) = &self.config {
            config.borrow_mut().sync();
        }
        let rows = self.measure(width);
        self.band = self.band.map(|band| PromptBand { rows, ..band });
    }

    /// Rows the prompt on screen wants at `width`.
    pub(super) fn measure(&self, width: u16) -> u16 {
        match self.kind() {
            Some(PromptKind::Question) => self.question.borrow().desired_height(width),
            Some(PromptKind::Config) => self
                .config
                .as_ref()
                .map_or(0, |config| config.borrow().desired_height(width)),
            Some(PromptKind::Approval) | None => self.permission.borrow().desired_height(width),
        }
    }

    pub(super) fn approval_active(&self) -> bool {
        matches!(self.held, Held::Calls(..))
    }

    pub(super) fn question_active(&self) -> bool {
        matches!(self.held, Held::Question(..))
    }

    /// The question on screen.
    pub(super) fn question_id(&self) -> Option<QuestionId> {
        match self.held {
            Held::Question(id, _) => Some(id),
            _ => None,
        }
    }

    /// Whether an approval or a question is on screen. The Config Prompt is not counted: it is
    /// in the band (`kind`) but a reply, a decision or an exit confirmation does not wait on it.
    pub(super) fn prompt_active(&self) -> bool {
        !matches!(self.held, Held::Nothing)
    }

    /// Whether a frame has drawn the prompt on screen since it took the keyboard.
    fn drawn(&self) -> bool {
        if self.question_active() {
            self.question.borrow().is_drawn()
        } else {
            self.permission.borrow().is_drawn()
        }
    }

    /// Forgets the answers to every question not asked in session `session_id`.
    pub(super) fn forget_other_sessions(&self, session_id: uuid::Uuid) {
        self.question.borrow_mut().forget_other_sessions(session_id);
    }

    pub(super) fn set_theme(&self, theme: UiTheme) {
        self.permission.borrow_mut().set_theme(theme.clone());
        self.question.borrow_mut().set_theme(theme.clone());
        if let Some(config) = &self.config {
            config.borrow_mut().set_theme(theme);
        }
    }

    #[cfg(test)]
    pub(super) fn set_dwell(&self, dwell: std::time::Duration) {
        self.permission.borrow_mut().set_dwell(dwell);
        self.question.borrow_mut().set_dwell(dwell);
    }

    #[cfg(test)]
    pub(super) fn set_published_rows(&mut self, rows: u16) {
        self.band = self.band.map(|band| PromptBand { rows, ..band });
    }
}

/// Wraps `command` so it reaches the loop of the session that owns the prompt.
fn scoped_to(owner: Owner, command: Command) -> Command {
    let (Owner::Root(session_id) | Owner::Child(session_id)) = owner;
    Command::SessionCommand {
        session_id,
        command: Box::new(command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::question::{Question, QuestionOption, QuestionRequest};
    use crate::ui::realm::components::prompt::{system_clock, test_support};
    use crate::ui::theme::default_theme;

    fn band() -> Band {
        Band::new(
            PermissionPrompt::new(default_theme(), system_clock()).without_dwell(),
            QuestionPrompt::new(default_theme(), system_clock()).without_dwell(),
        )
    }

    fn call() -> ApprovalCall {
        ApprovalCall {
            tool_item_id: uuid::Uuid::new_v4(),
            request: crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({"command": "pwd"}),
            },
        }
    }

    fn question() -> WaitingQuestion {
        let request = QuestionRequest {
            questions: vec![Question {
                id: "a".into(),
                header: None,
                question: "Choose".into(),
                options: vec![QuestionOption {
                    label: "First".into(),
                    description: None,
                }],
            }],
        }
        .validated()
        .unwrap();
        WaitingQuestion {
            id: QuestionId {
                session_id: uuid::Uuid::new_v4(),
                tool_item_id: uuid::Uuid::new_v4(),
            },
            request,
        }
    }

    fn show(band: &mut Band, next: Option<Shown>) -> BandChange {
        band.show(next, |_| "Child".into(), 1)
    }

    fn draw(band: &Band) {
        test_support::rows(80, 24, |frame| {
            if band.question_active() {
                band.question.borrow_mut().view(frame, frame.area());
            } else {
                band.permission.borrow_mut().view(frame, frame.area());
            }
        });
    }

    fn head(owner: Owner, calls: Vec<(ApprovalCall, ItemState)>) -> PromptHead {
        PromptHead {
            owner,
            calls,
            questions: Vec::new(),
        }
    }

    #[test]
    fn showing_moves_between_calls_a_question_and_nothing() {
        let mut band = band();
        assert_eq!(band.kind(), None);
        let owner = Owner::Root(uuid::Uuid::new_v4());

        let change = show(
            &mut band,
            Some(Shown::Calls(owner, vec![(call(), ItemState::Open)])),
        );
        assert_eq!(
            change,
            BandChange::Shown {
                closes_picker: true,
                collapses_checklist: true
            }
        );
        assert!(band.approval_active() && band.prompt_active() && !band.question_active());

        // A question replaces the calls, never joins them; nothing is already on screen to close.
        let asked = question();
        let id = asked.id;
        let change = show(&mut band, Some(Shown::Question(asked, ItemState::Open)));
        assert_eq!(
            change,
            BandChange::Shown {
                closes_picker: false,
                collapses_checklist: false
            }
        );
        assert!(band.question_active() && !band.approval_active());
        assert_eq!(band.question_id(), Some(id));

        assert_eq!(show(&mut band, None), BandChange::Hidden { refocus: true });
        assert!(!band.prompt_active());
        assert_eq!(show(&mut band, None), BandChange::Hidden { refocus: false });
    }

    #[test]
    fn a_new_calls_prompt_collapses_the_checklist_only_when_none_was_showing() {
        let mut band = band();
        let owner = Owner::Root(uuid::Uuid::new_v4());
        show(
            &mut band,
            Some(Shown::Calls(owner, vec![(call(), ItemState::Open)])),
        );
        let change = show(
            &mut band,
            Some(Shown::Calls(owner, vec![(call(), ItemState::Open)])),
        );
        assert_eq!(
            change,
            BandChange::Shown {
                closes_picker: false,
                collapses_checklist: false
            }
        );
    }

    #[test]
    fn the_band_follows_the_kind_on_screen_and_forgets_rows_when_it_changes() {
        let mut band = band();
        band.sync();
        assert_eq!(band.band(), None);
        let owner = Owner::Root(uuid::Uuid::new_v4());
        show(
            &mut band,
            Some(Shown::Calls(owner, vec![(call(), ItemState::Open)])),
        );
        band.sync();
        band.publish_rows(80);
        assert_eq!(band.kind(), Some(PromptKind::Approval));
        assert!(band.published_rows().is_some_and(|rows| rows > 0));

        show(
            &mut band,
            Some(Shown::Question(question(), ItemState::Open)),
        );
        band.sync();
        assert_eq!(band.kind(), Some(PromptKind::Question));
        assert_eq!(band.published_rows(), Some(0));

        show(&mut band, None);
        band.sync();
        assert_eq!(band.band(), None);
    }

    #[test]
    fn only_an_open_call_of_the_prompt_on_screen_takes_a_decision() {
        let mut band = band();
        let (open, sent) = (call(), call());
        let (open_id, sent_id) = (open.tool_item_id, sent.tool_item_id);
        let owner = Owner::Child(uuid::Uuid::new_v4());
        assert!(
            band.decide(open_id, Decision::Approve { note: None })
                .is_none()
        );
        show(
            &mut band,
            Some(Shown::Calls(
                owner,
                vec![(open, ItemState::Open), (sent, ItemState::Sent)],
            )),
        );
        let Some(Command::SessionCommand { session_id, .. }) =
            band.decide(open_id, Decision::Approve { note: None })
        else {
            panic!("an open call takes a decision");
        };
        let Owner::Child(child) = owner else {
            unreachable!()
        };
        assert_eq!(session_id, child);
        assert!(
            band.decide(sent_id, Decision::Deny { note: None })
                .is_none()
        );
        assert!(
            band.decide(uuid::Uuid::new_v4(), Decision::Deny { note: None })
                .is_none()
        );
    }

    #[test]
    fn a_reply_is_accepted_only_for_the_open_question_on_screen() {
        let mut band = band();
        let asked = question();
        let id = asked.id;
        assert!(!band.accepts_reply(id));
        show(
            &mut band,
            Some(Shown::Question(asked.clone(), ItemState::Sent)),
        );
        assert!(!band.accepts_reply(id));
        show(&mut band, Some(Shown::Question(asked, ItemState::Open)));
        assert!(band.accepts_reply(id));
        assert!(band.fail_question(id, "refused"));
        let other = QuestionId {
            tool_item_id: uuid::Uuid::new_v4(),
            ..id
        };
        assert!(!band.fail_question(other, "refused"));
    }

    #[test]
    fn an_undrawn_prompt_leaves_the_interrupt_to_the_composer() {
        let mut band = band();
        let owner = Owner::Root(uuid::Uuid::new_v4());
        let calls = vec![(call(), ItemState::Open)];
        show(&mut band, Some(Shown::Calls(owner, calls.clone())));
        assert_eq!(
            band.interrupt(Some(&head(owner, calls))),
            Interrupt::NotMine
        );
    }

    #[test]
    fn a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls() {
        let mut band = band();
        let root = Owner::Root(uuid::Uuid::new_v4());
        let calls = vec![(call(), ItemState::Open)];
        show(&mut band, Some(Shown::Calls(root, calls.clone())));
        draw(&band);
        let Interrupt::Cancel(Command::SessionCommand {
            session_id,
            command,
        }) = band.interrupt(Some(&head(root, calls)))
        else {
            panic!("a root prompt cancels");
        };
        let Owner::Root(root_id) = root else {
            unreachable!()
        };
        assert_eq!(session_id, root_id);
        assert!(matches!(*command, Command::Cancel));

        let child = Owner::Child(uuid::Uuid::new_v4());
        let (open, sent) = (call(), call());
        let open_id = open.tool_item_id;
        let calls = vec![(open, ItemState::Open), (sent, ItemState::Sent)];
        show(&mut band, Some(Shown::Calls(child, calls.clone())));
        draw(&band);
        assert_eq!(
            band.interrupt(Some(&head(child, calls))),
            Interrupt::Deny(vec![open_id])
        );
    }

    #[test]
    fn a_child_whose_decisions_are_all_on_their_way_swallows_a_repeated_interrupt() {
        let mut band = band();
        let child = Owner::Child(uuid::Uuid::new_v4());
        let calls = vec![(call(), ItemState::Sent)];
        show(&mut band, Some(Shown::Calls(child, calls.clone())));
        draw(&band);
        assert_eq!(
            band.interrupt(Some(&head(child, calls))),
            Interrupt::Handled
        );
    }

    #[test]
    fn a_question_on_screen_is_not_interrupted_by_the_band() {
        let mut band = band();
        let asked = question();
        let owner = Owner::Root(asked.id.session_id);
        show(&mut band, Some(Shown::Question(asked, ItemState::Open)));
        draw(&band);
        assert_eq!(
            band.interrupt(Some(&head(owner, Vec::new()))),
            Interrupt::NotMine
        );
    }
}
