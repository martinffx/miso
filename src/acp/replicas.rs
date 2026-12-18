//! The Sessions a thread follows: the root, and which Subagents are unfinished.
//! No IO: what a failure means is the owner's.

use std::collections::HashSet;

use uuid::Uuid;

use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::replica::{NeedsAttach, Replica};
use crate::agent::types::{Item, LiveChange, Session, ToolItemStatus, Turn};
use crate::protocol::{ChildSnapshot, Snapshot, Unfollowable, Update};
use crate::tool::ToolResult;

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

/// The Sessions a thread follows: the root, and which Subagents are unfinished, from the Daemon's
/// updates. No IO: what a failure means is the owner's.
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
        for child in children {
            let ChildSnapshot {
                session_id,
                session,
                live,
                ..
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
        }
        Self {
            root_id: session.id(),
            seen,
            named: spawned(&session).collect(),
            root: Replica::new(seq, session),
            unfinished,
        }
    }

    pub(super) fn root(&self) -> &Session {
        self.root.session()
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

    /// Folds an update of the root. A Subagent's own feed is not folded until something shows it
    /// (PR 2), so it can never end the thread.
    pub(super) fn apply(&mut self, id: Uuid, update: Update) -> Result<(), Failure> {
        if id != self.root_id {
            return Ok(());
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
            LiveChange::ChildStarted { session_id, .. } => {
                self.seen.insert(*session_id);
                self.unfinished.insert(*session_id);
            }
            LiveChange::ChildEnded { session_id, .. } => {
                self.seen.insert(*session_id);
                self.unfinished.remove(session_id);
            }
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::TurnOutput(_) => {}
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
