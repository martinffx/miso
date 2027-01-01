//! The Subagents a root has whose outcome its turns do not hold yet: running, ended and not
//! imported, or dead. Shared by the root's loop, its coordinator and the Server, so none of them
//! asks another what a Subagent is doing.

use super::attach::FeedHandle;
use super::lock;
use miso_core::protocol::AgentError;
use miso_core::types::{ContextBreakdown, LiveState, RunOutcome, Session, apply_decider};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

enum Child {
    /// A loop ran it, and the root has not imported its result.
    Followed(FeedHandle),
    /// No feed: an Assignment left open whose loop has not started, or a Subagent that died.
    Unfollowed(Box<Session>),
}

#[derive(Default)]
struct Children {
    /// In the order the root got them.
    open: Vec<(Uuid, Child)>,
    /// The last Context Breakdown of each imported Subagent, which no log holds.
    reports: HashMap<Uuid, (u32, Arc<ContextBreakdown>)>,
}

impl Children {
    fn position(&self, id: Uuid) -> Option<usize> {
        self.open.iter().position(|(known, _)| *known == id)
    }

    fn put(&mut self, id: Uuid, child: Child) {
        match self.position(id) {
            Some(at) => self.open[at].1 = child,
            None => self.open.push((id, child)),
        }
    }
}

/// One of `ChildFeeds::sessions`.
pub struct ChildSession {
    /// As of the last update of its feed.
    pub session: Session,
    /// A loop ran it and the root has not imported its result, even when `session` is settled.
    pub followed: bool,
}

impl ChildSession {
    /// Whether the user's stop has something of it to end.
    fn is_open(&self) -> bool {
        self.followed || is_unsettled(&self.session)
    }

    /// Whether it keeps a root with no Client open. A result still to be imported does; a
    /// Subagent parked on the user does not.
    fn is_executing(&self) -> bool {
        if is_unsettled(&self.session) {
            self.session.holds_root_open()
        } else {
            self.followed
        }
    }
}

fn is_unsettled(session: &Session) -> bool {
    session.delegation().is_some_and(|run| !run.is_settled())
}

/// A clone sees the same children.
#[derive(Clone, Default)]
pub struct ChildFeeds(Arc<Mutex<Children>>);

impl ChildFeeds {
    /// The feed of child `id`; `None` for one with no loop, or whose result the root holds: it is
    /// read from its log.
    pub fn get(&self, id: Uuid) -> Option<FeedHandle> {
        let children = lock(&self.0);
        match &children.open[children.position(id)?].1 {
            Child::Followed(feed) => Some(feed.clone()),
            Child::Unfollowed(_) => None,
        }
    }

    /// The feeds of every Subagent a loop ran and the root has not imported.
    pub fn all(&self) -> Vec<FeedHandle> {
        lock(&self.0)
            .open
            .iter()
            .filter_map(|(_, child)| match child {
                Child::Followed(feed) => Some(feed.clone()),
                Child::Unfollowed(_) => None,
            })
            .collect()
    }

    pub fn insert(&self, id: Uuid, feed: FeedHandle) {
        lock(&self.0).put(id, Child::Followed(feed));
    }

    /// Lists a Subagent that has no feed yet.
    pub fn hold(&self, session: Session) {
        lock(&self.0).put(session.id(), Child::Unfollowed(Box::new(session)));
    }

    /// Drops a child that ended with nothing to import.
    pub fn remove(&self, id: Uuid) {
        lock(&self.0).open.retain(|(known, _)| *known != id);
    }

    /// Drops a child whose result the root now holds, keeping its last Context Breakdown.
    pub fn retire(&self, child: &Session) {
        let mut children = lock(&self.0);
        children.open.retain(|(known, _)| *known != child.id());
        match child.assignment_breakdown() {
            Some(report) => children.reports.insert(child.id(), report),
            None => children.reports.remove(&child.id()),
        };
    }

    /// The Assignment a retired child's last report was of, with the report.
    pub fn report(&self, id: Uuid) -> Option<(u32, Arc<ContextBreakdown>)> {
        lock(&self.0).reports.get(&id).cloned()
    }

    /// The live state of Subagent `id`, which has no feed, beside the `session` its log holds.
    /// A finished one has the error of its outcome and the report its loop left, when that is of
    /// the same Assignment. One the root still holds may be ahead of its log, so it has the held
    /// live state.
    pub fn stored_live(&self, id: Uuid, session: &Session) -> LiveState {
        if let Some(held) = self.unfollowed(id) {
            let mut live = held.live().clone();
            // The Subagent's log can advance between the held Session and its own read.
            let matching =
                held.delegation()
                    .zip(session.delegation())
                    .is_some_and(|(previous, latest)| {
                        previous.is_settled()
                            && previous.assignment_number() == latest.assignment_number()
                    });
            if !matching {
                live.set_context_breakdown(None);
            }
            return live;
        }
        let mut live = session.live().clone();
        if let Some(run) = session.delegation() {
            if let Some(RunOutcome::Failed { error, .. }) = run.outcome() {
                live.set_error(AgentError::Other(error.clone()));
            }
            if let Some((number, breakdown)) = self.report(id)
                && number == run.assignment_number()
            {
                live.set_context_breakdown(breakdown);
            }
        }
        live
    }

    /// Settles child `id` as Failed with `error` and stops following it. An outcome it settled
    /// already stays. The Session after that; `None` when the root has no such child.
    pub fn fail(&self, id: Uuid, error: AgentError) -> Option<Session> {
        let mut session = self.session(id)?.session;
        let outcome = RunOutcome::Failed {
            error: error.to_string(),
            incomplete_response: String::new(),
        };
        // A refusal means it is settled already, which is the state wanted.
        let _ = apply_decider(&mut session, |s| s.settle_delegation(outcome));
        session.live_mut().set_error(error);
        self.hold(session.clone());
        Some(session)
    }

    pub fn session(&self, id: Uuid) -> Option<ChildSession> {
        self.sessions()
            .into_iter()
            .find(|child| child.session.id() == id)
    }

    /// The Session of child `id` when it has no feed.
    pub fn unfollowed(&self, id: Uuid) -> Option<Session> {
        self.session(id)
            .filter(|child| !child.followed)
            .map(|child| child.session)
    }

    pub fn sessions(&self) -> Vec<ChildSession> {
        // Each feed is read with the list unlocked, so no two locks are ever held.
        let held: Vec<Result<FeedHandle, Box<Session>>> = lock(&self.0)
            .open
            .iter()
            .map(|(_, child)| match child {
                Child::Followed(feed) => Ok(feed.clone()),
                Child::Unfollowed(session) => Err(session.clone()),
            })
            .collect();
        held.into_iter()
            .map(|child| match child {
                Ok(feed) => ChildSession {
                    session: feed.session(),
                    followed: true,
                },
                Err(session) => ChildSession {
                    session: *session,
                    followed: false,
                },
            })
            .collect()
    }

    /// Whether the user's stop would end work of a Subagent.
    pub fn any_open(&self) -> bool {
        self.sessions().iter().any(ChildSession::is_open)
    }

    /// Whether a Subagent keeps the root open.
    pub fn any_executing(&self) -> bool {
        self.sessions().iter().any(ChildSession::is_executing)
    }
}

#[cfg(test)]
mod tests;
