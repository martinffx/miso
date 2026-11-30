//! The submission lifecycle over the Agent Store: the draft sent to the Agent, awaited until the
//! matching result arrives, and kept in Composer History once accepted. The Composer is locked
//! exactly while a submission is awaiting, and an accepted draft is cleared only if the user has
//! not edited it since. What stays with the Model is what the draft's change means to the rest
//! of the UI: the exit prompt, focus and layout.
use crate::ui::realm::types::{AwaitingSubmission, SubmissionSource};
use crate::ui::store::agent::{awaiting, is_awaiting};
use crate::ui::store::{AgentStore, ComposerStore, Shared};
#[cfg(test)]
use std::sync::Arc;

pub(super) struct Submission {
    composer: Shared<ComposerStore>,
    agent: Shared<AgentStore>,
}

impl Submission {
    pub(super) fn new(composer: Shared<ComposerStore>, agent: Shared<AgentStore>) -> Self {
        Self { composer, agent }
    }

    /// Whether any submission is awaiting the Agent's answer.
    pub(super) fn is_awaiting_any(&self) -> bool {
        awaiting(self.agent.borrow().state()).is_some()
    }

    pub(super) fn is_awaiting(&self, submission_id: uuid::Uuid) -> bool {
        is_awaiting(self.agent.borrow().state(), submission_id)
    }

    /// Ends the wait for the outcome of `id`.
    pub(super) fn end_for(&mut self, id: uuid::Uuid) -> Option<AwaitingSubmission> {
        self.agent.borrow_mut().settle(id)
    }

    /// Ends the wait whatever the submission.
    pub(super) fn end(&mut self) -> Option<AwaitingSubmission> {
        self.agent.borrow_mut().abandon_awaiting()
    }

    /// Records an accepted draft in Composer History and clears the Composer, unless the user
    /// has edited it since it was sent. True when it was cleared.
    pub(super) fn settle(&mut self, awaiting: &AwaitingSubmission) -> bool {
        let SubmissionSource::Composer { draft } = &awaiting.source else {
            return false;
        };
        self.composer.borrow_mut().settle(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submission() -> (Submission, Shared<ComposerStore>) {
        let composer = Shared::new(ComposerStore::new(Arc::default()));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        // A dropped receiver would make the Agent gone, so it lives as long as the process.
        std::mem::forget(rx);
        let agent = Shared::new(AgentStore::detached().with_sink(tx));
        (Submission::new(composer.clone(), agent), composer)
    }

    /// Sends `text` through the Agent Store and returns the awaited submission's id.
    fn begin(submission: &Submission, text: &str, source: SubmissionSource) -> uuid::Uuid {
        submission
            .agent
            .borrow_mut()
            .submit(text.to_string(), source)
            .expect("the Agent is there")
    }

    fn from_draft(draft: &str) -> SubmissionSource {
        SubmissionSource::Composer {
            draft: draft.into(),
        }
    }

    fn type_into(composer: &Shared<ComposerStore>, text: &str) {
        composer.borrow_mut().edit(text, text.chars().count());
    }

    #[test]
    fn a_submission_is_awaiting_until_it_ends() {
        let (mut submission, _composer) = submission();
        assert!(!submission.is_awaiting_any());

        let id = begin(&submission, "hi", from_draft("hi"));
        assert!(submission.is_awaiting(id));
        assert!(submission.is_awaiting_any());

        let ended = submission.end().unwrap();
        assert_eq!(ended.id, id);
        assert!(!submission.is_awaiting_any());
        assert!(submission.end().is_none());
    }

    #[test]
    fn only_the_awaited_submission_ends_the_wait_for_its_id() {
        let (mut submission, _composer) = submission();
        let id = begin(&submission, "hi", from_draft("hi"));

        assert!(submission.end_for(uuid::Uuid::new_v4()).is_none());
        assert!(submission.is_awaiting(id));

        assert!(submission.end_for(id).is_some());
        assert!(!submission.is_awaiting_any());
    }

    #[test]
    fn an_accepted_draft_is_cleared_and_recalled_from_history() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        begin(&submission, "hello", from_draft("hello"));

        let awaiting = submission.end().unwrap();
        assert!(submission.settle(&awaiting));

        assert_eq!(&**composer.borrow().draft(), "");
        assert!(composer.borrow_mut().older());
        assert_eq!(&**composer.borrow().draft(), "hello");
    }

    #[test]
    fn an_edited_draft_is_recorded_but_not_cleared() {
        let (mut submission, composer) = submission();
        type_into(&composer, "hello");
        begin(&submission, "hello", from_draft("hello"));
        type_into(&composer, "hello again");

        let awaiting = submission.end().unwrap();
        assert!(!submission.settle(&awaiting));

        assert_eq!(&**composer.borrow().draft(), "hello again");
        assert!(composer.borrow_mut().older());
        assert_eq!(&**composer.borrow().draft(), "hello");
    }

    #[test]
    fn a_submission_that_is_not_the_draft_leaves_history_and_the_draft_alone() {
        let (mut submission, composer) = submission();
        type_into(&composer, "draft");
        begin(&submission, "/new", SubmissionSource::Picker);

        let awaiting = submission.end().unwrap();
        assert!(!submission.settle(&awaiting));

        assert_eq!(&**composer.borrow().draft(), "draft");
        assert!(!composer.borrow_mut().older());
    }
}
