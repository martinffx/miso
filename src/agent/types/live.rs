//! State that exists only while a Session is live. Never written to a Session Log.

use crate::agent::protocol::{
    AcceptedSubmission, AgentError, DecisionRejection, PreparationFailure, SubmissionId,
};
use crate::agent::types::{ItemId, Session};
use crate::config::ConfigState;
use crate::identity::{Same, same_map, same_vec, same_vec_by};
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
    /// The saved config and its overrides, root only; the loop sets it and a new Session keeps it.
    config: Option<Arc<ConfigState>>,
    /// The latest Session of each child, root only, in launch order (a map keyed by the random
    /// session id would sort them arbitrarily).
    children: imbl::Vector<(Uuid, Session)>,
}

/// Live state is the same when every field is. The destructuring is exhaustive, so a new field
/// must be handled.
impl Same for LiveState {
    fn same(&self, other: &Self) -> bool {
        let LiveState {
            mode,
            submission,
            error,
            preparation_failures,
            preparation_epoch,
            tool_progress,
            prompt_failures,
            config,
            children,
        } = self;
        let LiveState {
            mode: other_mode,
            submission: other_submission,
            error: other_error,
            preparation_failures: other_preparation_failures,
            preparation_epoch: other_preparation_epoch,
            tool_progress: other_tool_progress,
            prompt_failures: other_prompt_failures,
            config: other_config,
            children: other_children,
        } = other;
        preparation_epoch == other_preparation_epoch
            && mode.same(other_mode)
            && submission.same(other_submission)
            && error.same(other_error)
            && same_vec(preparation_failures, other_preparation_failures)
            && same_map(tool_progress, other_tool_progress)
            && same_map(prompt_failures, other_prompt_failures)
            && config.same(other_config)
            && same_vec_by(children, other_children, |(id, a), (other_id, b)| {
                id == other_id && a.same(b)
            })
    }
}

impl LiveState {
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

    pub fn config(&self) -> Option<&Arc<ConfigState>> {
        self.config.as_ref()
    }

    pub fn children(&self) -> &imbl::Vector<(Uuid, Session)> {
        &self.children
    }

    pub(crate) fn set_mode(&mut self, mode: &str) {
        if *self.mode != *mode {
            self.mode = Arc::from(mode);
        }
    }

    pub(crate) fn set_config(&mut self, config: Arc<ConfigState>) {
        if !self
            .config
            .as_ref()
            .is_some_and(|known| known.same(&config))
        {
            self.config = Some(config);
        }
    }

    pub(crate) fn set_tool_progress(&mut self, tool_item_id: ItemId, progress: ToolProgress) {
        self.tool_progress.insert(tool_item_id, Arc::new(progress));
    }

    pub(crate) fn prune_tool_progress(&mut self, tool_item_id: ItemId) {
        if self.tool_progress.contains_key(&tool_item_id) {
            self.tool_progress.remove(&tool_item_id);
        }
    }

    pub(crate) fn clear_tool_progress(&mut self) {
        if !self.tool_progress.is_empty() {
            self.tool_progress.clear();
        }
    }

    pub(crate) fn fail_prompt(&mut self, key: PromptKey, failure: PromptFailure) {
        self.prompt_failures.insert(key, Arc::new(failure));
    }

    pub(crate) fn prune_prompt_failure(&mut self, key: PromptKey) {
        if self.prompt_failures.contains_key(&key) {
            self.prompt_failures.remove(&key);
        }
    }

    /// Records the latest Session of a child: appended on first sight, so the order is the launch
    /// order, and replaced after that. A settled child never goes back to running, so a late
    /// version of one that has settled is dropped. A refusal of one of the child's approvals is
    /// pruned once the child no longer lists the call as waiting.
    pub(crate) fn put_child(&mut self, child: Session) {
        let id = child.id();
        let settled = |session: &Session| session.delegation().is_some_and(|d| d.is_settled());
        match self.children.iter().position(|(known, _)| *known == id) {
            Some(index) => {
                if settled(&self.children[index].1) && !settled(&child) {
                    return;
                }
                let stale = |key: &PromptKey, failure: &Arc<PromptFailure>| {
                    key.session_id == id
                        && matches!(**failure, PromptFailure::Decision(_))
                        && !child
                            .awaiting_approvals()
                            .iter()
                            .any(|tool| tool.id() == key.tool_item_id)
                };
                if self
                    .prompt_failures
                    .iter()
                    .any(|(key, failure)| stale(key, failure))
                {
                    self.prompt_failures
                        .retain(|key, failure| !stale(key, failure));
                }
                // A child that is the same as the stored one keeps the stored pointer.
                if !self.children[index].1.same(&child) {
                    self.children[index].1 = child;
                }
            }
            None => self.children.push_back((id, child)),
        }
    }

    /// Records an error against a child the root knows; an unknown child has nowhere to show it.
    pub(crate) fn fail_child(&mut self, id: Uuid, error: AgentError) {
        let Some(index) = self.children.iter().position(|(known, _)| *known == id) else {
            return;
        };
        let child = &mut self.children[index].1;
        child.live_mut().set_error(error);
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

    /// Drops the last error. A child never submits, so its next provider call clears it instead.
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    /// Clears what belongs to the previous submit: the error, the preparation failures and the
    /// prompt failures. A refusal for a call that never waited (or that the root cannot see)
    /// has no settling to prune it, so the next submit does.
    pub(crate) fn clear_submit_outcome(&mut self) {
        self.error = None;
        if !self.preparation_failures.is_empty() {
            self.preparation_failures.clear();
        }
        if !self.prompt_failures.is_empty() {
            self.prompt_failures.clear();
        }
    }

    /// A fresh Session keeps the mode and the config; everything else starts empty.
    pub(crate) fn reset_for_new_session(&mut self) {
        let mode = self.mode.clone();
        let config = self.config.take();
        *self = Self {
            mode,
            config,
            ..Self::default()
        };
    }
}

#[cfg(test)]
pub(crate) fn test_config_state() -> Arc<crate::config::ConfigState> {
    Arc::new(crate::config::ConfigState::for_test(
        Default::default(),
        std::path::Path::new("/unused/miso.toml"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::Session;
    use crate::agent::types::apply_decider;

    #[test]
    fn a_new_session_keeps_the_config() {
        let mut live = LiveState::default();
        let state = test_config_state();
        live.set_config(state.clone());

        live.reset_for_new_session();

        assert!(Arc::ptr_eq(live.config().unwrap(), &state));
    }

    #[test]
    fn setting_a_same_config_changes_nothing() {
        let mut live = LiveState::default();
        let state = test_config_state();
        live.set_config(state.clone());
        let before = live.clone();

        live.set_config(state);

        assert!(live.same(&before));
        let mut other = before.clone();
        other.set_config(test_config_state());
        assert!(!other.same(&before));
    }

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
    fn a_new_session_keeps_the_mode_and_drops_the_rest() {
        let mut live = LiveState::default();
        live.set_mode("plan");
        live.set_error(AgentError::Other("boom".into()));

        live.reset_for_new_session();

        assert_eq!(live.mode(), "plan");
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
    fn clearing_the_error_keeps_the_other_outcomes() {
        let mut live = LiveState::default();
        live.set_error(AgentError::Other("boom".into()));
        live.fail_prompt(
            PromptKey {
                session_id: Uuid::new_v4(),
                tool_item_id: ItemId::new_v4(),
            },
            PromptFailure::Decision(DecisionRejection::NotWaiting),
        );
        live.clear_error();
        assert!(live.error().is_none());
        assert_eq!(live.prompt_failures().len(), 1);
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

    #[test]
    fn a_child_session_has_no_config() {
        let mut parent = Session::default();
        parent.live_mut().set_config(test_config_state());
        assert!(parent.live().config().is_some());
        assert!(child_session(&parent).live().config().is_none());
    }

    fn child_session(parent: &Session) -> Session {
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                parent.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "assignment".into(),
                },
                "label".into(),
            ),
        )
    }

    #[test]
    fn children_are_listed_in_launch_order_and_replaced_in_place() {
        let parent = Session::default();
        let mut live = LiveState::default();
        let [mut first, second, third] = std::array::from_fn(|_| child_session(&parent));
        live.put_child(first.clone());
        live.put_child(second.clone());
        live.put_child(third.clone());

        first.live_mut().set_error(AgentError::Other("boom".into()));
        live.put_child(first.clone());

        let order: Vec<Uuid> = live.children().iter().map(|(id, _)| *id).collect();
        assert_eq!(order, [first.id(), second.id(), third.id()]);
        assert!(live.children()[0].1.live().error().is_some());
    }

    #[test]
    fn a_settled_child_is_never_replaced_by_an_unsettled_version_of_itself() {
        use crate::agent::types::RunOutcome;
        let parent = Session::default();
        let running = child_session(&parent);
        let mut settled = running.clone();
        apply_decider(&mut settled, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
        let mut live = LiveState::default();
        live.put_child(running.clone());
        live.put_child(settled.clone());

        live.put_child(running);

        assert_eq!(live.children()[0].1, settled);
    }

    #[test]
    fn an_error_for_an_unknown_child_is_dropped_and_for_a_known_one_is_recorded() {
        let parent = Session::default();
        let child = child_session(&parent);
        let mut live = LiveState::default();

        live.fail_child(child.id(), AgentError::Other("early".into()));
        assert!(live.children().is_empty());

        live.put_child(child.clone());
        live.fail_child(child.id(), AgentError::Other("boom".into()));
        let (_, listed) = &live.children()[0];
        assert_eq!(listed.live().error().unwrap().to_string(), "boom");
        assert!(!listed.same(&child));
    }

    #[test]
    fn a_refusal_of_a_childs_approval_is_pruned_when_the_child_stops_waiting() {
        let parent = Session::default();
        let child = child_session(&parent);
        let item = ItemId::new_v4();
        let key = PromptKey {
            session_id: child.id(),
            tool_item_id: item,
        };
        let mut live = LiveState::default();
        live.put_child(child.clone());
        live.fail_prompt(key, PromptFailure::Decision(DecisionRejection::NotWaiting));

        // The child does not list the call as waiting, so the refusal has nothing to refer to.
        live.put_child(child);

        assert!(live.prompt_failures().is_empty());
    }
}
