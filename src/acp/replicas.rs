//! The Sessions a thread follows: the root and each Subagent, folded from the Daemon's updates.
//! No IO: what a failure means is the owner's.

use std::collections::HashMap;

use uuid::Uuid;

use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::replica::{NeedsAttach, Replica};
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{LiveChange, RunOutcome, Session};
use crate::protocol::{ChildSnapshot, Snapshot, Unfollowable, Update};

/// Why a thread ended.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("the daemon closed this session")]
    Closed,
    #[error("this thread fell behind the daemon's updates")]
    Lagged,
    #[error("lost the connection to the daemon")]
    Lost,
    #[error(transparent)]
    Fold(#[from] NeedsAttach),
}

/// A followed Subagent: its updates fold until the root announces its end.
enum Child {
    Following(Replica),
    Ended(Replica),
}

impl Child {
    fn replica(&self) -> &Replica {
        match self {
            Self::Following(replica) | Self::Ended(replica) => replica,
        }
    }
}

/// The Sessions a thread follows: the root and each Subagent, folded from the Daemon's updates.
/// No IO: what a failure means is the owner's.
pub(super) struct Replicas {
    root_id: Uuid,
    root: Replica,
    children: HashMap<Uuid, Child>,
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
        let children = children
            .into_iter()
            .map(|child| {
                let ChildSnapshot {
                    session_id,
                    seq,
                    session,
                    live,
                } = child;
                let session = live
                    .iter()
                    .fold(session, |session, change| session.apply_live(change));
                (session_id, Child::Following(Replica::new(seq, session)))
            })
            .collect();
        Self {
            root_id: session.id(),
            root: Replica::new(seq, session),
            children,
        }
    }

    pub(super) fn root(&self) -> &Session {
        self.root.session()
    }

    /// The copy of Subagent `id`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "read by prompt and subagent updates in later tasks"
        )
    )]
    pub(super) fn child(&self, id: Uuid) -> Option<&Session> {
        self.children
            .get(&id)
            .map(|child| child.replica().session())
    }

    /// Whether a Subagent has not ended. Only the root's `ChildEnded` ends one: the child's own
    /// outcome is written before the root imports its result, so reading it would show a gap.
    pub(super) fn subagents_unfinished(&self) -> bool {
        self.children
            .values()
            .any(|child| matches!(child, Child::Following(_)))
    }

    /// Folds an update of Session `id` into its copy. A feed this thread does not follow is
    /// ignored.
    pub(super) fn apply(&mut self, id: Uuid, update: Update) -> Result<(), Failure> {
        if id != self.root_id {
            return self.apply_to_child(id, update);
        }
        let update =
            SessionUpdate::try_from(update).map_err(|unfollowable| match unfollowable {
                Unfollowable::Closed => Failure::Closed,
                Unfollowable::Lagged => Failure::Lagged,
            })?;
        self.root.apply(&update)?;
        if let SessionUpdate::Live { change, .. } = &update {
            self.announced(change);
        }
        Ok(())
    }

    /// The root announced or ended a Subagent.
    fn announced(&mut self, change: &LiveChange) {
        match change {
            // Its lines follow: its `Created` line fills the copy in whole.
            LiveChange::ChildStarted { session_id, .. } => {
                self.children
                    .entry(*session_id)
                    .or_insert_with(|| Child::Following(Replica::new(0, Session::default())));
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
            } => self.end(*session_id, outcome),
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::TurnOutput(_) => {}
        }
    }

    /// Settles Subagent `id` with `outcome` and stops following it. One that settled in its own
    /// log keeps its outcome.
    fn end(&mut self, id: Uuid, outcome: &RunOutcome) {
        let Some(Child::Following(replica)) = self.children.get(&id) else {
            return;
        };
        let mut draft = SessionDraft::new(replica.session().clone());
        let ended = match draft.apply_decider(|child| child.settle_delegation(outcome.clone())) {
            Ok(()) => Replica::new(replica.seq(), draft.into_parts().0),
            Err(_) => Replica::new(replica.seq(), replica.session().clone()),
        };
        self.children.insert(id, Child::Ended(ended));
    }

    fn apply_to_child(&mut self, id: Uuid, update: Update) -> Result<(), Failure> {
        let Some(Child::Following(replica)) = self.children.get_mut(&id) else {
            return Ok(());
        };
        // A Subagent's feed ending is told by the root's `ChildEnded`; a lag names the root.
        let Ok(update) = SessionUpdate::try_from(update) else {
            return Ok(());
        };
        // Changes that come before its `Created` line have nothing to change.
        if !matches!(update, SessionUpdate::Committed(_))
            && replica.session().delegation().is_none()
        {
            return Ok(());
        }
        Ok(replica.apply(&update)?)
    }
}
