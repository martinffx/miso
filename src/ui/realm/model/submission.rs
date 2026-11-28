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
use crate::ui::store::agent::{awaiting, is_awaiting};
use crate::ui::store::{AgentStore, Shared};

pub(super) struct Submission {
    composer: Shared<Composer>,
    agent: Shared<AgentStore>,
    /// Accepted Composer submissions for this Miso run, across Sessions.
    history: ComposerHistory,
}

impl Submission {
    pub(super) fn new(composer: Shared<Composer>, agent: Shared<AgentStore>) -> Self {
        Self {
            composer,
            agent,
            history: ComposerHistory::new(),
        }
    }

    /// Whether any submission is awaiting the Agent's answer.
    pub(super) fn is_awaiting_any(&self) -> bool {
        awaiting(self.agent.borrow().state()).is_some()
    }

    pub(super) fn is_awaiting(&self, submission_id: uuid::Uuid) -> bool {
        is_awaiting(self.agent.borrow().state(), submission_id)
    }

    /// Sends `text` to the Agent through the Agent Store and, if it was sent, locks the Composer
    /// until the answer arrives. False when the Agent is gone.
    pub(super) fn begin(&mut self, text: String, source: SubmissionSource) -> bool {
        let sent = self.agent.borrow_mut().submit(text, source).is_some();
        if sent {
            self.composer.borrow_mut().set_locked(true);
        }
        sent
    }

    /// Ends the wait for the outcome of `id` and unlocks the Composer.
    pub(super) fn end_for(&mut self, id: uuid::Uuid) -> Option<AwaitingSubmission> {
        let awaiting = self.agent.borrow_mut().settle(id)?;
        self.composer.borrow_mut().set_locked(false);
        Some(awaiting)
    }

    /// Ends the wait whatever the submission and unlocks the Composer.
    pub(super) fn end(&mut self) -> Option<AwaitingSubmission> {
        let awaiting = self.agent.borrow_mut().abandon_awaiting()?;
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
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        // A dropped receiver would make the Agent gone, so it lives as long as the process.
        std::mem::forget(rx);
        let agent = Shared::new(AgentStore::detached().with_sink(tx));
        (Submission::new(composer.clone(), agent), composer)
    }

    /// Begins a submission and returns its id.
    fn begin(submission: &mut Submission, text: &str, source: SubmissionSource) -> uuid::Uuid {
        assert!(submission.begin(text.to_string(), source));
        awaiting(submission.agent.borrow().state()).unwrap().id
    }

    fn from_draft(draft: &str) -> SubmissionSource {
        SubmissionSource::Composer {
            draft: draft.into(),
        }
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
        assert!(!locked(&composer));

        let id = begin(&mut submission, "hi", from_draft("hi"));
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
    fn only_the_awaited_submission_ends_the_wait_for_its_id() {
        let (mut submission, composer) = submission();
        let id = begin(&mut submission, "hi", from_draft("hi"));

        assert!(submission.end_for(uuid::Uuid::new_v4()).is_none());
        assert!(submission.is_awaiting(id));
        assert!(locked(&composer));

        assert!(submission.end_for(id).is_some());
        assert!(!locked(&composer));
    }

    #[test]
    fn an_accepted_draft_is_cleared_and_recalled_from_history() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        begin(&mut submission, "hello", from_draft("hello"));

        let awaiting = submission.end().unwrap();
        assert!(submission.settle(&awaiting));

        assert_eq!(composer.borrow().text(), "");
        assert_eq!(submission.older().as_deref(), Some("hello"));
    }

    #[test]
    fn an_edited_draft_is_recorded_but_not_cleared() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        begin(&mut submission, "hello", from_draft("hello"));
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
        begin(&mut submission, "/new", SubmissionSource::Picker);

        let awaiting = submission.end().unwrap();
        assert!(!submission.settle(&awaiting));

        assert_eq!(composer.borrow().text(), "draft");
        assert_eq!(submission.older(), None);
    }
}
