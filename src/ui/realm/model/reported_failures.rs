//! What the Agent failed to prepare, reported to the user once.
//!
//! The Model asks what is new in a published Session and acts on the answer; the cursors that
//! make a failure reported once are private.

use std::collections::HashMap;

use uuid::Uuid;

use crate::agent::protocol::{PreparationFailure, PreparationFailureReason};
use crate::agent::types::{LiveState, Session};

#[derive(Default)]
pub(super) struct ReportedFailures {
    /// The last preparation epoch reported, by owning Session.
    preparation: HashMap<Uuid, u64>,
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

    fn failure(token: &str) -> PreparationFailure {
        PreparationFailure {
            token: token.to_string(),
            reason: PreparationFailureReason::MissingFile,
        }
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
}
