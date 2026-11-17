//! What the Agent failed to prepare or apply, reported to the user once.
//!
//! The Model asks what is new in a published Session and acts on the answer; the cursors that
//! make a failure reported once are private.

use std::collections::HashMap;
use std::sync::Arc;

use uuid::Uuid;

use crate::agent::protocol::{PreparationFailure, PreparationFailureReason};
use crate::agent::types::{LiveState, PromptFailure, PromptKey, Session};

#[derive(Default)]
pub(super) struct ReportedFailures {
    /// The last preparation epoch reported, by owning Session.
    preparation: HashMap<Uuid, u64>,
    /// The prompt failures already offered, by prompt.
    prompts: HashMap<PromptKey, Arc<PromptFailure>>,
}

impl ReportedFailures {
    /// The wording of each new preparation failure batch of the root and of each child. Each
    /// batch has its own epoch, so an identical batch after a resubmit is reported again and a
    /// skipped version loses nothing.
    pub(super) fn preparation(&mut self, session: &Session) -> Vec<String> {
        std::iter::once(session)
            .chain(session.live().children().iter().map(|(_, child)| child))
            .filter_map(|owner| {
                let live = owner.live();
                self.preparation_batch(owner.id(), live.preparation_epoch(), live)
            })
            .collect()
    }

    fn preparation_batch(&mut self, owner: Uuid, epoch: u64, live: &LiveState) -> Option<String> {
        if live.preparation_failures().is_empty() || self.preparation.get(&owner) == Some(&epoch) {
            return None;
        }
        self.preparation.insert(owner, epoch);
        let failures: Vec<_> = live.preparation_failures().iter().cloned().collect();
        Some(preparation_wording(&failures))
    }

    /// The prompt failures not yet offered. The root's refusal of a child's approval and the
    /// child's own rejection can name the same prompt; the root's entry wins. An entry is
    /// offered once, when its pointer differs from the one handled, so frames that see it again
    /// or skip versions neither repeat nor lose it.
    pub(super) fn prompts(&mut self, session: &Session) -> Vec<(PromptKey, Arc<PromptFailure>)> {
        let live = session.live();
        self.new_prompts(
            live.prompt_failures().iter().chain(
                live.children()
                    .iter()
                    .flat_map(|(_, child)| child.live().prompt_failures().iter()),
            ),
        )
    }

    fn new_prompts<'a>(
        &mut self,
        offered: impl Iterator<Item = (&'a PromptKey, &'a Arc<PromptFailure>)>,
    ) -> Vec<(PromptKey, Arc<PromptFailure>)> {
        let mut failures = HashMap::new();
        for (key, failure) in offered {
            failures.entry(*key).or_insert(failure);
        }
        self.prompts.retain(|key, _| failures.contains_key(key));
        let mut fresh = Vec::new();
        for (key, failure) in failures {
            if self
                .prompts
                .get(&key)
                .is_some_and(|handled| Arc::ptr_eq(handled, failure))
            {
                continue;
            }
            self.prompts.insert(key, Arc::clone(failure));
            fresh.push((key, Arc::clone(failure)));
        }
        fresh
    }
}

fn preparation_wording(failures: &[PreparationFailure]) -> String {
    failures
        .iter()
        .map(|failure| {
            format!(
                "{}: {}",
                failure.token,
                match failure.reason {
                    PreparationFailureReason::UnknownSkill => "unknown skill",
                    PreparationFailureReason::InvalidSkill => "invalid skill package",
                    PreparationFailureReason::SkillInvocationDisabled =>
                        "skill invocation disabled",
                    PreparationFailureReason::SkillLoadFailed => "skill load failed",
                    PreparationFailureReason::InvalidPath => "invalid path",
                    PreparationFailureReason::OutsideWorkspace => "outside workspace",
                    PreparationFailureReason::MissingFile => "file not found",
                    PreparationFailureReason::NotAFile => "not a file",
                    PreparationFailureReason::InvalidUtf8 => "not UTF-8 text",
                    PreparationFailureReason::TooLarge => "file too large",
                    PreparationFailureReason::ReadFailed => "read failed",
                    PreparationFailureReason::CallLimitExceeded => "too many context requests",
                    PreparationFailureReason::AggregateLimitExceeded =>
                        "combined context output too large",
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::DecisionRejection;
    use crate::agent::types::ItemId;

    fn failure(token: &str) -> PreparationFailure {
        PreparationFailure {
            token: token.to_string(),
            reason: PreparationFailureReason::MissingFile,
        }
    }

    fn key(session_id: Uuid) -> PromptKey {
        PromptKey {
            session_id,
            tool_item_id: ItemId::new_v4(),
        }
    }

    fn decision(reason: DecisionRejection) -> PromptFailure {
        PromptFailure::Decision(reason)
    }

    fn with_preparation(batch: &[&str]) -> Session {
        let mut session = Session::default();
        fail_preparation(&mut session, batch);
        session
    }

    fn fail_preparation(session: &mut Session, batch: &[&str]) {
        session
            .live_mut()
            .set_preparation_failures(batch.iter().map(|token| failure(token)).collect());
    }

    fn with_prompt(key: PromptKey, failure: PromptFailure) -> Session {
        let mut session = Session::default();
        session.live_mut().fail_prompt(key, failure);
        session
    }

    #[test]
    fn a_preparation_batch_is_worded_once_per_epoch() {
        let mut reported = ReportedFailures::default();
        let mut session = with_preparation(&["@a", "@b"]);
        assert_eq!(
            reported.preparation(&session),
            ["@a: file not found; @b: file not found"]
        );
        assert!(reported.preparation(&session).is_empty());
        fail_preparation(&mut session, &["@a", "@b"]);
        assert_eq!(reported.preparation(&session).len(), 1);
    }

    #[test]
    fn an_empty_batch_and_each_owner_are_tracked_separately() {
        let mut reported = ReportedFailures::default();
        let mut root = Session::default();
        assert!(reported.preparation(&root).is_empty());
        fail_preparation(&mut root, &["@a"]);
        let child = with_preparation(&["@a"]);
        root.live_mut().put_child(child);
        assert_eq!(reported.preparation(&root).len(), 2);
        assert!(reported.preparation(&root).is_empty());
    }

    #[test]
    fn a_prompt_failure_is_offered_once_by_pointer() {
        let mut reported = ReportedFailures::default();
        let key = key(Uuid::new_v4());
        let mut session = with_prompt(key, decision(DecisionRejection::NotWaiting));
        assert_eq!(reported.prompts(&session).len(), 1);
        assert!(reported.prompts(&session).is_empty());
        session
            .live_mut()
            .fail_prompt(key, decision(DecisionRejection::NotWaiting));
        assert_eq!(reported.prompts(&session).len(), 1);
    }

    #[test]
    fn a_child_prompt_failure_is_offered() {
        let mut reported = ReportedFailures::default();
        let child = Session::default();
        let key = key(child.id());
        let child = with_prompt(key, decision(DecisionRejection::NotWaiting));
        let mut root = Session::default();
        root.live_mut().put_child(child);
        let fresh = reported.prompts(&root);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].0, key);
    }

    #[test]
    fn the_root_entry_wins_over_a_child_entry_for_the_same_prompt() {
        let mut reported = ReportedFailures::default();
        let child = Session::default();
        let key = key(child.id());
        let mut root = Session::default();
        root.live_mut()
            .put_child(with_prompt(key, decision(DecisionRejection::NotWaiting)));
        root.live_mut()
            .fail_prompt(key, decision(DecisionRejection::AlreadyDecided));
        let fresh = reported.prompts(&root);
        assert_eq!(fresh.len(), 1);
        assert_eq!(
            *fresh[0].1,
            PromptFailure::Decision(DecisionRejection::AlreadyDecided)
        );
    }

    #[test]
    fn a_prompt_that_leaves_and_returns_is_offered_again() {
        let mut reported = ReportedFailures::default();
        let key = key(Uuid::new_v4());
        let session = with_prompt(key, decision(DecisionRejection::RulesRefused));
        reported.prompts(&session);
        assert!(reported.prompts(&Session::default()).is_empty());
        assert_eq!(reported.prompts(&session).len(), 1);
    }
}
