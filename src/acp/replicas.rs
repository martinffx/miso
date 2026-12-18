//! The Sessions a thread follows: the root, each Subagent, and which Subagents are unfinished.
//! No IO: what a failure means is the owner's.

use std::collections::HashSet;

use uuid::Uuid;

use crate::acp::requests::Waiting;
use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::replica::{NeedsAttach, Replica};
use crate::agent::types::{
    DelegationMetadata, Item, LiveChange, RunOutcome, Session, ToolItemStatus, Turn,
};
use crate::identity::Same;
use crate::protocol::{ChildSnapshot, Snapshot, Unfollowable, Update};
use crate::session_store::log::Seq;
use crate::tool::ToolResult;

/// Why a thread ended.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("lost the connection to the daemon")]
    Lost,
    #[error("the daemon would not reopen the session: {0}")]
    Reopen(String),
    #[error("lost the daemon and could not connect again: {0}")]
    Reconnect(String),
    #[error(
        "the daemon lost this session before it had any turns, so it cannot be resumed; start a new thread"
    )]
    NoTurns,
}

/// Why the root's feed cannot be followed: the thread asks the Daemon for a Snapshot.
#[derive(Debug, thiserror::Error)]
pub(super) enum Gap {
    /// The Daemon closed the root: it has to be opened again.
    #[error("the daemon closed this session")]
    Closed,
    #[error("this thread fell behind the daemon's updates")]
    Lagged,
    #[error(transparent)]
    Fold(#[from] NeedsAttach),
}

/// A Subagent, folded from its own feed.
struct Child {
    id: Uuid,
    /// As the root announced it, or its Snapshot listed it.
    delegation: DelegationMetadata,
    replica: Replica,
    /// False once an update of its feed did not fold: it stays as it was, and the thread goes on.
    following: bool,
    /// How it ended, once the root has said so or its Snapshot showed.
    outcome: Option<RunOutcome>,
}

/// A Subagent as the thread shows it.
pub(super) struct Subagent<'a> {
    pub(super) id: Uuid,
    pub(super) delegation: &'a DelegationMetadata,
    pub(super) session: &'a Session,
    pub(super) running: bool,
    pub(super) outcome: Option<&'a RunOutcome>,
}

/// The Sessions a thread follows: the root, each Subagent, and which Subagents are unfinished,
/// from the Daemon's updates. No IO: what a failure means is the owner's.
pub(super) struct Replicas {
    root_id: Uuid,
    root: Replica,
    /// The Subagents that have not ended.
    unfinished: HashSet<Uuid>,
    /// Every Subagent the root has announced or ended, or the Snapshot listed.
    seen: HashSet<Uuid>,
    /// The Subagents the root's Session already named when it was opened. A loaded Session can
    /// name an old one whose log the Snapshot does not hold, which this thread never sees.
    named: HashSet<Uuid>,
    /// The Subagents the thread follows, in the order they were seen.
    children: Vec<Child>,
}

impl Replicas {
    /// The Sessions of a Snapshot, with its Live Changes applied.
    pub(super) fn new(snapshot: Snapshot) -> Self {
        let Snapshot {
            seq,
            session,
            live,
            children,
        } = snapshot;
        let session = live
            .iter()
            .fold(session, |session, change| session.apply_live(change));
        let imported = imported_results(&session);
        let mut seen = HashSet::new();
        let mut unfinished = HashSet::new();
        let mut followed = Vec::new();
        for child in children {
            let ChildSnapshot {
                session_id,
                seq,
                session,
                live,
            } = child;
            let session = live
                .iter()
                .fold(session, |session, change| session.apply_live(change));
            // A Snapshot also holds finished children, read from their logs, for which no
            // `ChildEnded` follows: one that settled in its own log, or whose result the root
            // imported, has ended.
            let ended = session
                .delegation()
                .is_some_and(|delegation| delegation.is_settled())
                || imported.contains(&session_id);
            seen.insert(session_id);
            if !ended {
                unfinished.insert(session_id);
            }
            match session.delegation().cloned() {
                Some(delegation) => followed.push(Child {
                    id: session_id,
                    outcome: delegation.outcome().cloned(),
                    delegation,
                    replica: Replica::new(seq, session),
                    following: true,
                }),
                None => {
                    tracing::warn!(%session_id, "a snapshot listed a child that is not a subagent")
                }
            }
        }
        Self {
            root_id: session.id(),
            seen,
            named: spawned(&session).collect(),
            root: Replica::new(seq, session),
            unfinished,
            children: followed,
        }
    }

    pub(super) fn root(&self) -> &Session {
        self.root.session()
    }

    /// The last line of the root that was folded.
    pub(super) fn seq(&self) -> Seq {
        self.root.seq()
    }

    /// Follows the Sessions of `snapshot` instead, which is as fresh as the Daemon has. The
    /// Subagents the Session named when it was opened, and those seen since, stay as they were.
    pub(super) fn reattach(&mut self, snapshot: Snapshot) {
        let mut next = Self::new(snapshot);
        next.named = std::mem::take(&mut self.named);
        next.seen.extend(self.seen.drain());
        *self = next;
    }

    /// Whether a Subagent may still be running: one has not ended, or the root's Session holds a
    /// finished `spawn_agent` call for one that is not announced yet (the receipt is sent before
    /// the announcement). Only the root's `ChildEnded` ends one: the child's own outcome is
    /// written before the root imports its result, so reading it would show a gap.
    pub(super) fn subagents_unfinished(&self) -> bool {
        !self.unfinished.is_empty() || self.unannounced_spawn()
    }

    /// Whether a `spawn_agent` call that settled in this thread's time names a Subagent the root
    /// has not announced, ended, or imported the result of.
    fn unannounced_spawn(&self) -> bool {
        let imported = imported_results(self.root());
        spawned(self.root()).any(|id| {
            !self.named.contains(&id) && !self.seen.contains(&id) && !imported.contains(&id)
        })
    }

    /// The Subagents, which the thread shows however they ended, in the order they were seen.
    pub(super) fn subagents(&self) -> impl Iterator<Item = Subagent<'_>> {
        self.children.iter().map(|child| Subagent {
            id: child.id,
            delegation: &child.delegation,
            session: child.replica.session(),
            running: self.unfinished.contains(&child.id),
            outcome: child.outcome.as_ref(),
        })
    }

    /// The Sessions whose calls may wait on the user: the root, and the Subagents that run and are
    /// followed. A Subagent that ended has nothing left to decide, and one that is not followed
    /// shows a state that may be old.
    pub(super) fn waiting(&self) -> Waiting<'_> {
        let children = self
            .children
            .iter()
            .filter(|child| child.following && self.unfinished.contains(&child.id))
            .map(|child| child.replica.session())
            .collect();
        Waiting::new(self.root(), children)
    }

    /// Folds an update of the feed of Session `id`, and whether anything the thread shows changed.
    /// A Subagent's feed that does not fold is no longer followed, and never ends the thread;
    /// a feed nobody announced is ignored.
    pub(super) fn apply(&mut self, id: Uuid, update: Update) -> Result<bool, Gap> {
        if id != self.root_id {
            return Ok(self.apply_to_child(id, update));
        }
        let update =
            SessionUpdate::try_from(update).map_err(|unfollowable| match unfollowable {
                Unfollowable::Closed => Gap::Closed,
                Unfollowable::Lagged => Gap::Lagged,
            })?;
        let before = self.root.session().clone();
        self.root.apply(&update)?;
        let mut changed = !self.root.session().same(&before);
        if let SessionUpdate::Live { change, .. } = &update {
            changed |= self.announced(change);
        }
        Ok(changed)
    }

    fn apply_to_child(&mut self, id: Uuid, update: Update) -> bool {
        let Some(child) = self.children.iter_mut().find(|child| child.id == id) else {
            return false;
        };
        // A feed that closes or lags is told by the root's `ChildEnded`, or by its own lag.
        let Ok(update) = SessionUpdate::try_from(update) else {
            return false;
        };
        if !child.following {
            return false;
        }
        let before = child.replica.session().clone();
        match child.replica.apply(&update) {
            Ok(()) => !child.replica.session().same(&before),
            Err(error) => {
                tracing::warn!(%error, %id, "a subagent's update did not fold; no longer following it");
                child.following = false;
                true
            }
        }
    }

    /// The root announced or ended a Subagent; whether that changed which are unfinished or
    /// which the thread follows.
    fn announced(&mut self, change: &LiveChange) -> bool {
        match change {
            LiveChange::ChildStarted {
                session_id,
                delegation,
            } => {
                self.seen.insert(*session_id);
                let listed = self.children.iter().any(|child| child.id == *session_id);
                if !listed {
                    // Its feed follows with a `Created` line that fills in the whole Session.
                    self.children.push(Child {
                        id: *session_id,
                        delegation: delegation.clone(),
                        replica: Replica::new(0, Session::default()),
                        following: true,
                        outcome: None,
                    });
                }
                self.unfinished.insert(*session_id) || !listed
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
            } => {
                self.seen.insert(*session_id);
                if let Some(child) = self
                    .children
                    .iter_mut()
                    .find(|child| child.id == *session_id)
                {
                    child.outcome = Some(outcome.clone());
                }
                self.unfinished.remove(session_id)
            }
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::TurnOutput(_) => false,
        }
    }
}

/// The Subagents whose Delegated Results the root holds.
fn imported_results(root: &Session) -> HashSet<Uuid> {
    root.turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => Some(result.attribution().child_session_id),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
        })
        .collect()
}

/// The Subagents the root's finished `spawn_agent` calls name, from their receipts.
fn spawned(root: &Session) -> impl Iterator<Item = Uuid> + '_ {
    root.turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        })
        .flat_map(|assistant| assistant.items().iter())
        .filter_map(|item| match &**item {
            Item::Tool(tool)
                if tool.name() == "spawn_agent" && tool.status() == ToolItemStatus::Completed =>
            {
                let Some(ToolResult::Completed { output }) = tool.result() else {
                    return None;
                };
                let id = output.data.as_ref()?.get("agent_id")?.as_str()?;
                Uuid::parse_str(id).ok()
            }
            Item::Tool(_) | Item::Response(_) | Item::Reasoning(_) => None,
        })
}
