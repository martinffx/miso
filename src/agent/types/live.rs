//! State that exists only while a Session is live. Never written to a Session Record.

use crate::agent::protocol::{
    AcceptedSubmission, AgentError, DecisionRejection, PreparationFailure, SubmissionId,
};
use crate::agent::types::ItemId;
use crate::tool::context::ToolProgress;
use std::sync::Arc;
use uuid::Uuid;

/// Names the prompt a failure belongs to: one tool item in one Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PromptKey {
    pub session_id: Uuid,
    pub tool_item_id: ItemId,
}

/// Why the Agent did not apply what the user answered on a prompt. The prompt keeps waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptFailure {
    /// A manual decision on a call was not applied.
    Decision(DecisionRejection),
    /// A reply to a question was not applied.
    Question(AgentError),
}

/// How the Agent answered one submission. The UI acts on it once, when `id` is the one it awaits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmissionOutcome {
    pub id: SubmissionId,
    pub result: Result<AcceptedSubmission, AgentError>,
}

/// Live-only state carried by a Session in a `#[serde(skip)]` field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    /// Bumped on every `LiveSession::update`, so the UI can tell cheaply whether anything changed.
    revision: u64,
    /// A copy of the loop's active mode id, set by the loop. Empty until the loop first publishes.
    mode: Arc<str>,
    /// The Agent's answer to the latest submission, replaced whole.
    submission: Option<Arc<SubmissionOutcome>>,
    /// The last error, replaced whole and cleared on the next submit.
    error: Option<Arc<AgentError>>,
    /// Why the last user turn's context could not be prepared; goes with `pending_restorations`.
    preparation_failures: imbl::Vector<PreparationFailure>,
    /// Counts the batches of preparation failures published, so a repeated identical batch is
    /// still a new one to the UI.
    preparation_epoch: u64,
    /// The latest progress of each running tool, pruned when the tool settles.
    tool_progress: imbl::HashMap<ItemId, Arc<ToolProgress>>,
    /// Decisions and question replies the Agent did not apply, replaced whole per prompt. The UI
    /// acts when an entry's pointer changes; the Agent prunes it when the item stops waiting.
    prompt_failures: imbl::HashMap<PromptKey, Arc<PromptFailure>>,
}

impl LiveState {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn submission(&self) -> Option<&Arc<SubmissionOutcome>> {
        self.submission.as_ref()
    }

    pub fn error(&self) -> Option<&Arc<AgentError>> {
        self.error.as_ref()
    }

    pub fn preparation_failures(&self) -> &imbl::Vector<PreparationFailure> {
        &self.preparation_failures
    }

    pub fn preparation_epoch(&self) -> u64 {
        self.preparation_epoch
    }

    pub fn tool_progress(&self) -> &imbl::HashMap<ItemId, Arc<ToolProgress>> {
        &self.tool_progress
    }

    pub fn prompt_failures(&self) -> &imbl::HashMap<PromptKey, Arc<PromptFailure>> {
        &self.prompt_failures
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision += 1;
    }

    pub(crate) fn set_mode(&mut self, mode: &str) {
        if *self.mode != *mode {
            self.mode = Arc::from(mode);
        }
    }

    pub(crate) fn set_tool_progress(&mut self, tool_item_id: ItemId, progress: ToolProgress) {
        self.tool_progress.insert(tool_item_id, Arc::new(progress));
    }

    pub(crate) fn prune_tool_progress(&mut self, tool_item_id: ItemId) {
        self.tool_progress.remove(&tool_item_id);
    }

    pub(crate) fn clear_tool_progress(&mut self) {
        self.tool_progress.clear();
    }

    pub(crate) fn fail_prompt(&mut self, key: PromptKey, failure: PromptFailure) {
        self.prompt_failures.insert(key, Arc::new(failure));
    }

    pub(crate) fn prune_prompt_failure(&mut self, key: PromptKey) {
        self.prompt_failures.remove(&key);
    }

    pub(crate) fn set_submission(
        &mut self,
        id: SubmissionId,
        result: Result<AcceptedSubmission, AgentError>,
    ) {
        self.submission = Some(Arc::new(SubmissionOutcome { id, result }));
    }

    pub(crate) fn set_error(&mut self, error: AgentError) {
        self.error = Some(Arc::new(error));
    }

    pub(crate) fn set_preparation_failures(&mut self, failures: Vec<PreparationFailure>) {
        if !failures.is_empty() {
            self.preparation_epoch += 1;
        }
        self.preparation_failures = failures.into_iter().collect();
    }

    /// Clears what belongs to the previous submit: the error, the preparation failures and the
    /// prompt failures. A refusal for a call that never waited (or that the root cannot see)
    /// has no settling to prune it, so the next submit does.
    pub(crate) fn clear_submit_outcome(&mut self) {
        self.error = None;
        self.preparation_failures.clear();
        self.prompt_failures.clear();
    }

    /// A fresh Session keeps the mode and the revision counter; everything else starts empty.
    pub(crate) fn reset_for_new_session(&mut self) {
        let (revision, mode) = (self.revision, self.mode.clone());
        *self = Self {
            revision,
            mode,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::Session;

    #[test]
    fn serializing_a_session_never_writes_live_state() {
        let mut session = Session::default();
        let live = session.live_mut();
        live.set_mode("plan-mode-marker");
        live.set_error(AgentError::Other("error-marker".into()));
        live.set_preparation_failures(vec![PreparationFailure {
            token: "token-marker".into(),
            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
        }]);

        let json = serde_json::to_string(&session).unwrap();

        for marker in ["live", "marker", "revision", "preparation"] {
            assert!(!json.contains(marker), "{marker} leaked into {json}");
        }
    }

    #[test]
    fn tool_progress_is_replaced_per_tool_and_pruned() {
        let mut live = LiveState::default();
        let (a, b) = (ItemId::new_v4(), ItemId::new_v4());
        let progress = |text: &str| ToolProgress {
            text: text.into(),
            data: None,
        };
        live.set_tool_progress(a, progress("one"));
        live.set_tool_progress(a, progress("two"));
        live.set_tool_progress(b, progress("other"));

        assert_eq!(live.tool_progress()[&a].text, "two");
        live.prune_tool_progress(a);
        assert!(!live.tool_progress().contains_key(&a));
        assert!(live.tool_progress().contains_key(&b));
    }

    #[test]
    fn a_prompt_failure_is_replaced_whole_per_prompt_and_pruned() {
        let mut live = LiveState::default();
        let key = PromptKey {
            session_id: Uuid::new_v4(),
            tool_item_id: ItemId::new_v4(),
        };
        live.fail_prompt(key, PromptFailure::Decision(DecisionRejection::NotWaiting));
        let first = live.prompt_failures()[&key].clone();
        live.fail_prompt(key, PromptFailure::Decision(DecisionRejection::NotWaiting));

        assert!(!Arc::ptr_eq(&first, &live.prompt_failures()[&key]));
        live.prune_prompt_failure(key);
        assert!(live.prompt_failures().is_empty());
    }

    #[test]
    fn a_new_session_keeps_the_mode_and_the_revision_and_drops_the_rest() {
        let mut live = LiveState::default();
        live.set_mode("plan");
        live.bump_revision();
        live.set_error(AgentError::Other("boom".into()));

        live.reset_for_new_session();

        assert_eq!(live.mode(), "plan");
        assert_eq!(live.revision(), 1);
        assert!(live.error().is_none());
    }

    #[test]
    fn the_next_submit_clears_prompt_failures() {
        let mut live = LiveState::default();
        live.fail_prompt(
            PromptKey {
                session_id: Uuid::new_v4(),
                tool_item_id: ItemId::new_v4(),
            },
            PromptFailure::Decision(DecisionRejection::NotWaiting),
        );
        live.clear_submit_outcome();
        assert!(live.prompt_failures().is_empty());
    }

    #[test]
    fn a_new_session_drops_prompt_failures() {
        let mut live = LiveState::default();
        live.fail_prompt(
            PromptKey {
                session_id: Uuid::new_v4(),
                tool_item_id: ItemId::new_v4(),
            },
            PromptFailure::Question(AgentError::Other("x".into())),
        );
        live.reset_for_new_session();
        assert!(live.prompt_failures().is_empty());
    }
}
