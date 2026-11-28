//! The prompt band's owner: the three prompts that can sit above the composer (approval,
//! question, Config Prompt), which one is on screen and the rows it wants.
//!
//! The Model tells it which prompt to show and acts on what comes back (closing the picker,
//! collapsing the checklist, moving focus). The prompts select their own payload from the stores;
//! the precedence between them lives here.

use crate::agent::protocol::QuestionId;
use crate::ui::realm::components::config_prompt::ConfigPrompt;
use crate::ui::realm::components::permission_prompt::PermissionPrompt;
use crate::ui::realm::components::question_prompt::QuestionPrompt;
use crate::ui::store::Shared;
use crate::ui::store::screen::{PromptBand, PromptKind};

/// What the prompt above the composer is asked to show.
pub(super) enum Shown {
    Approval,
    Question(QuestionId),
}

/// What an approval or a question holds: never both, never half of each.
enum Held {
    Nothing,
    Approval,
    Question(QuestionId),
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

pub(super) struct Band {
    permission: Shared<PermissionPrompt>,
    question: Shared<QuestionPrompt>,
    config: Shared<ConfigPrompt>,
    held: Held,
    /// The prompt on screen and the rows it wants, so the layout need not wrap its body again.
    /// A change of kind forgets the rows.
    band: Option<PromptBand>,
}

impl Band {
    pub(super) fn new(
        permission: PermissionPrompt,
        question: QuestionPrompt,
        config: ConfigPrompt,
    ) -> Self {
        Self {
            permission: Shared::new(permission),
            question: Shared::new(question),
            config: Shared::new(config),
            held: Held::Nothing,
            band: None,
        }
    }

    pub(super) fn permission_handle(&self) -> Shared<PermissionPrompt> {
        self.permission.clone()
    }

    pub(super) fn config_handle(&self) -> Shared<ConfigPrompt> {
        self.config.clone()
    }

    pub(super) fn question_handle(&self) -> Shared<QuestionPrompt> {
        self.question.clone()
    }

    /// Shows `next`, or hides whatever is shown when it is `None`. The prompt takes its payload
    /// from the Agent Store itself.
    pub(super) fn show(&mut self, next: Option<Shown>) -> BandChange {
        let was_active = self.prompt_active();
        let was_approval = self.approval_active();
        match next {
            None => {
                self.held = Held::Nothing;
                BandChange::Hidden {
                    refocus: was_active,
                }
            }
            Some(Shown::Approval) => {
                self.held = Held::Approval;
                BandChange::Shown {
                    closes_picker: !was_active,
                    collapses_checklist: !was_approval,
                }
            }
            Some(Shown::Question(id)) => {
                self.held = Held::Question(id);
                BandChange::Shown {
                    closes_picker: !was_active,
                    collapses_checklist: false,
                }
            }
        }
    }

    /// The kind on screen: a question over an approval over the Config Prompt.
    pub(super) fn kind(&self) -> Option<PromptKind> {
        match self.held {
            Held::Question(..) => Some(PromptKind::Question),
            Held::Approval => Some(PromptKind::Approval),
            Held::Nothing => self.config.borrow().is_open().then_some(PromptKind::Config),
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
        self.config.borrow_mut().sync();
        let rows = self.measure(width);
        self.band = self.band.map(|band| PromptBand { rows, ..band });
    }

    /// Rows the prompt on screen wants at `width`.
    pub(super) fn measure(&self, width: u16) -> u16 {
        match self.kind() {
            Some(PromptKind::Question) => self.question.borrow_mut().desired_height(width),
            Some(PromptKind::Config) => self.config.borrow().desired_height(width),
            Some(PromptKind::Approval) | None => self.permission.borrow_mut().desired_height(width),
        }
    }

    pub(super) fn approval_active(&self) -> bool {
        matches!(self.held, Held::Approval)
    }

    pub(super) fn question_active(&self) -> bool {
        matches!(self.held, Held::Question(..))
    }

    /// The question on screen.
    pub(super) fn question_id(&self) -> Option<QuestionId> {
        match self.held {
            Held::Question(id) => Some(id),
            _ => None,
        }
    }

    /// Whether an approval or a question is on screen. The Config Prompt is not counted: it is
    /// in the band (`kind`) but a reply, a decision or an exit confirmation does not wait on it.
    pub(super) fn prompt_active(&self) -> bool {
        !matches!(self.held, Held::Nothing)
    }

    /// Whether a frame has drawn the prompt on screen since it took the keyboard.
    pub(super) fn drawn(&self) -> bool {
        if self.question_active() {
            self.question.borrow_mut().is_drawn()
        } else {
            self.permission.borrow_mut().is_drawn()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::components::prompt::system_clock;
    use crate::ui::store::AgentStore;

    fn band() -> Band {
        let agent = Shared::new(AgentStore::detached());
        let ui = Shared::default();
        Band::new(
            PermissionPrompt::new(agent.clone(), ui.clone(), system_clock()).without_dwell(),
            QuestionPrompt::new(agent.clone(), ui.clone(), system_clock()).without_dwell(),
            ConfigPrompt::new(
                agent,
                ui,
                Vec::new(),
                crate::ui::theme::default_theme(),
                system_clock(),
            ),
        )
    }

    fn question() -> QuestionId {
        QuestionId {
            session_id: uuid::Uuid::new_v4(),
            tool_item_id: uuid::Uuid::new_v4(),
        }
    }

    #[test]
    fn showing_moves_between_calls_a_question_and_nothing() {
        let mut band = band();
        assert_eq!(band.kind(), None);

        let change = band.show(Some(Shown::Approval));
        assert_eq!(
            change,
            BandChange::Shown {
                closes_picker: true,
                collapses_checklist: true
            }
        );
        assert!(band.approval_active() && band.prompt_active() && !band.question_active());

        // A question replaces the calls, never joins them; nothing is already on screen to close.
        let id = question();
        let change = band.show(Some(Shown::Question(id)));
        assert_eq!(
            change,
            BandChange::Shown {
                closes_picker: false,
                collapses_checklist: false
            }
        );
        assert!(band.question_active() && !band.approval_active());
        assert_eq!(band.question_id(), Some(id));

        assert_eq!(band.show(None), BandChange::Hidden { refocus: true });
        assert!(!band.prompt_active());
        assert_eq!(band.show(None), BandChange::Hidden { refocus: false });
    }

    #[test]
    fn a_new_calls_prompt_collapses_the_checklist_only_when_none_was_showing() {
        let mut band = band();
        band.show(Some(Shown::Approval));
        let change = band.show(Some(Shown::Approval));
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
        band.show(Some(Shown::Approval));
        band.sync();
        band.set_published_rows(7);
        assert_eq!(band.kind(), Some(PromptKind::Approval));
        assert_eq!(band.published_rows(), Some(7));

        band.show(Some(Shown::Question(question())));
        band.sync();
        assert_eq!(band.kind(), Some(PromptKind::Question));
        assert_eq!(band.published_rows(), Some(0));

        band.show(None);
        band.sync();
        assert_eq!(band.band(), None);
    }
}
