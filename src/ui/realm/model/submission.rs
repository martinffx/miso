//! The Composer's submission lifecycle: the draft sent to the Agent, locked until the matching
//! result arrives, and kept in Composer History once accepted.
//!
//! The owner holds the typed Composer handle, so the Composer is locked exactly while a
//! submission is awaiting, and an accepted draft is cleared only if the user has not edited it
//! since. What stays with the Model is what the draft's change means to the rest of the UI:
//! the exit prompt, focus and layout.
use crate::command::registry::{SkillLookup, skill_named_by};
use crate::skills::SkillCatalog;
use crate::ui::realm::components::composer::Composer;
use crate::ui::realm::composer_history::ComposerHistory;
use crate::ui::realm::types::{AwaitingSubmission, SubmissionSource};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{Shared, UiStore};

pub(super) struct Submission {
    composer: Shared<Composer>,
    ui: Shared<UiStore>,
    /// Accepted Composer submissions for this Miso run, across Sessions.
    history: ComposerHistory,
}

impl Submission {
    pub(super) fn new(composer: Shared<Composer>, ui: Shared<UiStore>) -> Self {
        Self {
            composer,
            ui,
            history: ComposerHistory::new(),
        }
    }

    /// Whether any submission is awaiting the Agent's answer.
    pub(super) fn is_awaiting_any(&self) -> bool {
        self.ui.borrow().select(|ui| ui.awaiting.is_some())
    }

    pub(super) fn is_awaiting(&self, submission_id: uuid::Uuid) -> bool {
        self.ui.borrow().select(|ui| {
            ui.awaiting
                .as_ref()
                .is_some_and(|awaiting| awaiting.id == submission_id)
        })
    }

    /// Starts awaiting `id` and locks the Composer.
    pub(super) fn begin(&mut self, id: uuid::Uuid, source: SubmissionSource) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Awaiting(Some(AwaitingSubmission { id, source })));
        self.composer.borrow_mut().set_locked(true);
    }

    /// Ends the wait and unlocks the Composer.
    pub(super) fn end(&mut self) -> Option<AwaitingSubmission> {
        let awaiting = self.ui.borrow().select(|ui| ui.awaiting.clone())?;
        self.ui.borrow_mut().dispatch(UiAction::Awaiting(None));
        self.composer.borrow_mut().set_locked(false);
        Some(awaiting)
    }

    /// Records an accepted draft in Composer History and clears the Composer, unless the user
    /// has edited it since it was sent. True when it was cleared.
    pub(super) fn settle(&mut self, awaiting: &AwaitingSubmission) -> bool {
        let SubmissionSource::Composer { draft } = &awaiting.source else {
            return false;
        };
        self.history.record(draft);
        let unchanged = self.composer.borrow().text() == *draft;
        if unchanged {
            self.clear();
        }
        unchanged
    }

    /// Empties the Composer and takes it out of history browsing.
    pub(super) fn clear(&mut self) {
        self.composer.borrow_mut().clear();
        self.history.reconcile("");
    }

    /// Brings what is derived from the draft in step with it: the hint for a Skill's arguments
    /// and the Composer History position.
    pub(super) fn edited(&mut self, skills: &SkillCatalog) {
        let text = self.composer.borrow().text();
        let hint = match skill_named_by(&text, skills) {
            SkillLookup::Invocable { name, .. } => skills
                .get(name)
                .and_then(|skill| skill.metadata().argument_hint.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.composer.borrow_mut().set_argument_hint(&hint);
        self.history.reconcile(&text);
    }

    /// The next older history entry to show.
    pub(super) fn older(&mut self) -> Option<String> {
        let text = self.composer.borrow().text();
        self.history.older(text)
    }

    /// The next newer history entry, or the draft put aside, to show.
    pub(super) fn newer(&mut self) -> Option<String> {
        let text = self.composer.borrow().text();
        self.history.newer(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::component::AppComponent;
    use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers};

    fn submission() -> (Submission, Shared<Composer>) {
        let composer = Shared::new(Composer::new());
        (
            Submission::new(composer.clone(), Shared::<UiStore>::default()),
            composer,
        )
    }

    fn sent(draft: &str) -> (uuid::Uuid, SubmissionSource) {
        (
            uuid::Uuid::new_v4(),
            SubmissionSource::Composer {
                draft: draft.into(),
            },
        )
    }

    fn type_into(composer: &Shared<Composer>, text: &str) {
        composer.borrow_mut().write(text, text.chars().count());
    }

    /// A locked Composer ignores a typed key.
    fn locked(composer: &Shared<Composer>) -> bool {
        let key = Event::Keyboard(KeyEvent {
            code: Key::Char('x'),
            modifiers: KeyModifiers::NONE,
        });
        let before = composer.borrow().text();
        composer.borrow_mut().on(&key);
        let ignored = composer.borrow().text() == before;
        composer.borrow_mut().write(&before, before.chars().count());
        ignored
    }

    #[test]
    fn the_composer_is_locked_exactly_while_a_submission_is_awaiting() {
        let (mut submission, composer) = submission();
        let (id, source) = sent("hi");
        assert!(!locked(&composer));

        submission.begin(id, source);
        assert!(submission.is_awaiting(id));
        assert!(submission.is_awaiting_any());
        assert!(locked(&composer));

        let ended = submission.end().unwrap();
        assert_eq!(ended.id, id);
        assert!(!submission.is_awaiting_any());
        assert!(!locked(&composer));
        assert!(submission.end().is_none());
    }

    #[test]
    fn an_accepted_draft_is_cleared_and_recalled_from_history() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        let (id, source) = sent("hello");
        submission.begin(id, source);

        let awaiting = submission.end().unwrap();
        assert!(submission.settle(&awaiting));

        assert_eq!(composer.borrow().text(), "");
        assert_eq!(submission.older().as_deref(), Some("hello"));
    }

    #[test]
    fn an_edited_draft_is_recorded_but_not_cleared() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        let (id, source) = sent("hello");
        submission.begin(id, source);
        type_into(&composer, "hello again");

        let awaiting = submission.end().unwrap();
        assert!(!submission.settle(&awaiting));

        assert_eq!(composer.borrow().text(), "hello again");
        submission.edited(&SkillCatalog::default());
        assert_eq!(submission.older().as_deref(), Some("hello"));
    }

    #[test]
    fn a_submission_that_is_not_the_draft_leaves_history_and_the_draft_alone() {
        let (mut submission, composer) = submission();
        type_into(&composer, "draft");
        let (id, _) = sent("");
        submission.begin(id, SubmissionSource::Picker);

        let awaiting = submission.end().unwrap();
        assert!(!submission.settle(&awaiting));

        assert_eq!(composer.borrow().text(), "draft");
        assert_eq!(submission.older(), None);
    }
}
