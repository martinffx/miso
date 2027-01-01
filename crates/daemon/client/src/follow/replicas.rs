//! The Sessions a Client follows: the root, each Subagent, and which Subagents are unfinished.
//! No IO: what a failure means is the owner's.

use std::collections::HashSet;
use std::sync::Arc;

use uuid::Uuid;

use super::waiting::Waiting;
use crate::protocol::{ChildSnapshot, ListedState, Snapshot, Unfollowable, Update};
use miso_core::identity::Same;
use miso_core::provider::types::ProviderPause;
use miso_core::replica::{NeedsAttach, Replica};
use miso_core::session_log::Seq;
use miso_core::session_log::SessionUpdate;
use miso_core::tool::ToolResult;
use miso_core::types::{
    ContextBreakdown, DelegationMetadata, Item, LiveChange, RunOutcome, Session, ToolItemStatus,
    Turn,
};

/// What a Subagent is doing: running, or ended with how it did when that is known.
#[derive(Clone, Copy)]
pub enum Work<'a> {
    Running,
    /// Not running, and how it ended when that is known.
    Idle(Option<&'a RunOutcome>),
}

/// Why the root's feed cannot be followed: the Client asks the Daemon for a Snapshot.
#[derive(Debug, thiserror::Error)]
pub enum Gap {
    /// The Daemon closed the root: it has to be opened again.
    #[error("the daemon closed this session")]
    Closed,
    #[error("this client fell behind the daemon's updates")]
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
    /// How it ended, once the root has said so or its Snapshot showed.
    outcome: Option<RunOutcome>,
}

/// A Subagent as the Client shows it.
pub struct Subagent<'a> {
    pub id: Uuid,
    pub delegation: &'a DelegationMetadata,
    pub session: &'a Session,
    pub work: Work<'a>,
}

/// The Sessions a Client follows: the root, each Subagent, and which Subagents are unfinished,
/// from the Daemon's updates. No IO: what a failure means is the owner's.
pub struct Replicas {
    root_id: Uuid,
    root: Replica,
    /// The Subagents that have not ended.
    unfinished: HashSet<Uuid>,
    /// Every Subagent the root has announced or ended, or the Snapshot listed.
    seen: HashSet<Uuid>,
    /// The Subagents the root's Session already named when it was opened. A loaded Session can
    /// name an old one whose log the Snapshot does not hold, which this Client never sees.
    named: HashSet<Uuid>,
    /// The Subagents the Client follows, in the order they were seen.
    children: Vec<Child>,
}

impl Replicas {
    /// The Sessions of a Snapshot, with its Live Changes applied. The Subagents it lists are known
    /// from the list alone: each one's Session arrives later (`load`).
    pub fn new(snapshot: Snapshot) -> Self {
        let Snapshot {
            seq,
            session,
            live,
            subagents,
            context_breakdown,
            mcp: _,
            project_servers: _,
            sandbox: _,
            provider_pause,
        } = snapshot;
        let session = with_live(session, &live, provider_pause, context_breakdown);
        let imported = imported_results(&session);
        let mut seen = HashSet::new();
        let mut unfinished = HashSet::new();
        for listed in subagents {
            seen.insert(listed.session_id);
            // A list can be ahead of the root: a Subagent whose Assignment the root has already
            // imported a result for has ended, whatever the list says.
            let ended = imported.contains(&(listed.session_id, listed.assignment_number));
            if matches!(listed.state, ListedState::Running { .. }) && !ended {
                unfinished.insert(listed.session_id);
            }
        }
        Self {
            root_id: session.id(),
            seen,
            named: spawned(&session).collect(),
            root: Replica::new(seq, session),
            unfinished,
            children: Vec::new(),
        }
    }

    /// Follows `child`, a Subagent's Session the Client asked for: the assignment it is on, and how
    /// its own log has it. A Subagent whose Session the Client already holds is replaced by this
    /// one, which is newer.
    pub fn load(&mut self, child: ChildSnapshot) {
        let ChildSnapshot {
            session_id,
            seq,
            session,
            live,
            provider_pause,
            context_breakdown,
        } = child;
        let session = with_live(session, &live, provider_pause, context_breakdown);
        let Some(delegation) = session.delegation().cloned() else {
            tracing::warn!(%session_id, "a loaded Subagent is not a delegated Session");
            return;
        };
        self.seen.insert(session_id);
        let loaded = Child {
            id: session_id,
            outcome: delegation.outcome().cloned(),
            delegation,
            replica: Replica::new(seq, session),
        };
        match self
            .children
            .iter_mut()
            .find(|child| child.id == session_id)
        {
            Some(held) => *held = loaded,
            None => self.children.push(loaded),
        }
    }

    pub fn root(&self) -> &Session {
        self.root.session()
    }

    /// The last line of the root that was folded.
    pub fn seq(&self) -> Seq {
        self.root.seq()
    }

    /// Follows the Sessions of `snapshot` instead, which is as fresh as the Daemon has. The
    /// Subagents the Session named when it was opened, and those seen since, stay as they were.
    /// `Follow` takes a fresh Snapshot, so that the prompts are matched to it after this.
    pub(crate) fn reattach(&mut self, snapshot: Snapshot) {
        let mut next = Self::new(snapshot);
        next.named = std::mem::take(&mut self.named);
        next.seen.extend(self.seen.drain());
        *self = next;
    }

    /// Whether a Subagent may still be running: one has not ended, or the root's Session holds a
    /// finished `subagent` call for one that is not announced yet (the receipt can come
    /// before the announcement). Only the root's `ChildEnded` ends one: the child's own outcome is
    /// written before the root imports its result, so reading it would show a gap.
    pub fn subagents_unfinished(&self) -> bool {
        self.subagents_unfinished_besides(&HashSet::new())
    }

    /// As `subagents_unfinished`, not counting the Subagents in `others`.
    pub fn subagents_unfinished_besides(&self, others: &HashSet<Uuid>) -> bool {
        !self.unfinished.is_subset(others) || self.unannounced_spawn()
    }

    /// Whether a `subagent` call that settled in this Client's time names a Subagent the root
    /// has not announced, ended, or imported the result of.
    fn unannounced_spawn(&self) -> bool {
        let imported = imported_results(self.root());
        spawned(self.root()).any(|id| {
            !self.named.contains(&id)
                && !self.seen.contains(&id)
                && !imported.iter().any(|(child, _)| *child == id)
        })
    }

    /// The Subagents, which the Client shows however they ended, in the order they were seen.
    pub fn subagents(&self) -> impl Iterator<Item = Subagent<'_>> {
        self.children.iter().map(|child| Subagent {
            id: child.id,
            delegation: &child.delegation,
            session: child.replica.session(),
            work: if self.unfinished.contains(&child.id) {
                Work::Running
            } else {
                Work::Idle(child.outcome.as_ref())
            },
        })
    }

    /// The Sessions whose calls may wait on the user: the root, and the Subagents that run. A
    /// Subagent that ended has nothing left to decide.
    pub fn waiting(&self) -> Waiting<'_> {
        let children = self
            .children
            .iter()
            .filter(|child| self.unfinished.contains(&child.id))
            .map(|child| child.replica.session())
            .collect();
        Waiting::new(self.root(), children)
    }

    /// Folds an update of the feed of Session `id`, and whether anything the Client shows
    /// changed. A Subagent's feed that lags or does not fold is a gap like the root's, so the
    /// Client attaches again and every Subagent is rebuilt from the Snapshot; a feed nobody
    /// announced is ignored.
    pub fn apply(&mut self, id: Uuid, update: Update) -> Result<bool, Gap> {
        if id != self.root_id {
            return self.apply_to_child(id, update);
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

    fn apply_to_child(&mut self, id: Uuid, update: Update) -> Result<bool, Gap> {
        let Some(child) = self.children.iter_mut().find(|child| child.id == id) else {
            return Ok(false);
        };
        // A feed that closes is told by the root's `ChildEnded`.
        let update = match SessionUpdate::try_from(update) {
            Ok(update) => update,
            Err(Unfollowable::Closed) => return Ok(false),
            Err(Unfollowable::Lagged) => return Err(Gap::Lagged),
        };
        let before = child.replica.session().clone();
        child.replica.apply(&update)?;
        Ok(!child.replica.session().same(&before))
    }

    /// The root announced or ended a Subagent; whether that changed which are unfinished or
    /// which the Client follows.
    fn announced(&mut self, change: &LiveChange) -> bool {
        match change {
            LiveChange::ChildStarted {
                session_id,
                delegation,
            } => {
                self.seen.insert(*session_id);
                let newly_listed = if let Some(child) = self
                    .children
                    .iter_mut()
                    .find(|child| child.id == *session_id)
                {
                    child.delegation = delegation.clone();
                    false
                } else {
                    // Its feed follows with a `Created` line that fills in the whole Session.
                    self.children.push(Child {
                        id: *session_id,
                        delegation: delegation.clone(),
                        replica: Replica::new(0, Session::default()),
                        outcome: None,
                    });
                    true
                };
                self.unfinished.insert(*session_id) || newly_listed
            }
            LiveChange::ChildEnded {
                session_id,
                outcome,
                context_breakdown,
            } => {
                self.seen.insert(*session_id);
                let mut changed = false;
                if let Some(child) = self
                    .children
                    .iter_mut()
                    .find(|child| child.id == *session_id)
                {
                    // A snapshot can be ahead of the end. A failed write can leave the log
                    // behind it, in which case the end still retires the follow.
                    if let Some((number, details)) = context_breakdown {
                        let listed = child.replica.session();
                        let folded = listed
                            .delegation()
                            .map(DelegationMetadata::assignment_number);
                        if folded.is_some_and(|n| n > *number) {
                            return false;
                        }
                        if folded == Some(*number) && listed.live().context_breakdown().is_none() {
                            let mut session = listed.clone();
                            session.live_mut().set_context_breakdown(details.clone());
                            child.replica = Replica::new(child.replica.seq(), session);
                            changed = true;
                        }
                    }
                    child.outcome = Some(outcome.clone());
                }
                self.unfinished.remove(session_id) || changed
            }
            LiveChange::Mode(_)
            | LiveChange::Config(_)
            | LiveChange::Error(_)
            | LiveChange::PreparationFailed { .. }
            | LiveChange::ContextBreakdown(_)
            | LiveChange::Mcp(_)
            | LiveChange::ProjectServers(_)
            | LiveChange::TurnOutput(_)
            | LiveChange::ProviderPause(_) => false,
        }
    }
}

/// A Snapshot's `session` with the live state sent beside it.
fn with_live(
    session: Session,
    live: &[LiveChange],
    pause: Option<ProviderPause>,
    context_breakdown: Option<Arc<ContextBreakdown>>,
) -> Session {
    live.iter()
        .fold(session, |session, change| session.apply_live(change))
        .apply_live(&LiveChange::ProviderPause(pause))
        .apply_live(&LiveChange::ContextBreakdown(context_breakdown))
}

/// The Subagent Assignments whose Delegated Results the root holds.
fn imported_results(root: &Session) -> HashSet<(Uuid, u32)> {
    root.turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::DelegatedResult(result) => {
                let attribution = result.attribution();
                Some((attribution.child_session_id, attribution.assignment_number))
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
                None
            }
        })
        .collect()
}

/// The Subagents the root's finished `subagent` calls name, from their receipts.
fn spawned(root: &Session) -> impl Iterator<Item = Uuid> + '_ {
    root.turns()
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
        })
        .flat_map(|assistant| assistant.items().iter())
        .filter_map(|item| match &**item {
            Item::Tool(tool)
                if tool.name() == "subagent" && tool.status() == ToolItemStatus::Completed =>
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
