//! The Sessions a Client follows: the root, each Subagent, and which Subagents are unfinished.
//! No IO: what a failure means is the owner's.

use std::collections::HashSet;

use uuid::Uuid;

use super::assemble::{Paged, Pages};
use super::waiting::Waiting;
use crate::protocol::{
    ClientMessage, ListedState, RpcError, Snapshot, TurnsReply, Unfollowable, Update,
};
use miso_core::identity::Same;
use miso_core::protocol::RequestId;
use miso_core::replica::{NeedsAttach, Replica};
use miso_core::session_log::Seq;
use miso_core::session_log::SessionUpdate;
use miso_core::tool::ToolResult;
use miso_core::types::{
    DelegationMetadata, Item, LiveChange, RunOutcome, Session, ToolItemStatus, Turn,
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

/// A Subagent the root has listed or announced.
struct Child {
    id: Uuid,
    /// The Assignment the root last listed or announced for it.
    assignment: u32,
    /// How it ended, once the list, the root or its Snapshot has said.
    outcome: Option<RunOutcome>,
    held: Held,
}

/// What the Client holds of a Subagent's Session.
enum Held {
    /// Named by the root alone. Nothing of it is folded: the Daemon sends nothing of one that was
    /// not asked for, and anything still on its way is older than a later answer. `stale` is the
    /// copy from before the Client attached again, shown until an answer replaces it.
    Listed { stale: Option<Box<Loaded>> },
    /// Its turns are on the way (`assemble`).
    Loading {
        pages: Pages,
        stale: Option<Box<Loaded>>,
    },
    /// Its updates are folded. One the root has just announced is still filling: the Daemon
    /// joins it without being asked, and its first lines build the Session.
    Loaded(Box<Loaded>),
}

/// A Subagent's Session, folded from its own feed.
struct Loaded {
    delegation: DelegationMetadata,
    replica: Replica,
}

impl Held {
    /// The copy the Client shows, if it has one.
    fn copy(&self) -> Option<&Loaded> {
        match self {
            Self::Listed { stale } | Self::Loading { stale, .. } => stale.as_deref(),
            Self::Loaded(loaded) => Some(loaded),
        }
    }
}

/// What a reply about a Subagent's turns led to.
pub enum Answered {
    /// It is not a call this waits on.
    Not,
    /// More is to be sent for.
    Ask(ClientMessage),
    /// The Session of this Subagent is whole, or did not turn out to be its.
    Loaded(Uuid),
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
    /// The Subagents listed or announced, in the order they were seen.
    children: Vec<Child>,
}

impl Replicas {
    /// The Sessions of a Snapshot, with its Live Changes applied. The Subagents it lists are known
    /// from the list alone: each one's Session arrives when it is asked for (`ask_running`,
    /// `ask_finished`).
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
        let session = live
            .iter()
            .fold(session, |session, change| session.apply_live(change))
            .apply_live(&LiveChange::ProviderPause(provider_pause))
            .apply_live(&LiveChange::ContextBreakdown(context_breakdown));
        let mut seen = HashSet::new();
        let mut unfinished = HashSet::new();
        let mut children = Vec::new();
        for listed in subagents {
            seen.insert(listed.session_id);
            if matches!(listed.state, ListedState::Running { .. }) {
                unfinished.insert(listed.session_id);
            }
            children.push(Child {
                id: listed.session_id,
                assignment: listed.assignment_number,
                outcome: match listed.state {
                    ListedState::Ended { outcome } => Some(outcome),
                    ListedState::Running { .. } => None,
                },
                held: Held::Listed { stale: None },
            });
        }
        Self {
            root_id: session.id(),
            seen,
            named: spawned(&session).collect(),
            root: Replica::new(seq, session),
            unfinished,
            children,
        }
    }

    /// Asks for each running Subagent that is not already on its way, and returns each Subagent
    /// with the `turns` call to send. Call it only after attaching: one announced later is joined
    /// by the Daemon unasked.
    pub fn ask_running(&mut self) -> Vec<(Uuid, ClientMessage)> {
        let unfinished = &self.unfinished;
        self.children
            .iter_mut()
            .filter(|child| unfinished.contains(&child.id))
            .filter(|child| matches!(child.held, Held::Listed { .. }))
            .filter_map(|child| child.ask().map(|call| (child.id, call)))
            .collect()
    }

    /// Asks for Subagent `id`, which has finished: the `turns` call to send, or `None` when it runs
    /// or is already on its way.
    pub fn ask_finished(&mut self, id: Uuid) -> Option<ClientMessage> {
        if self.unfinished.contains(&id) {
            return None;
        }
        self.child_mut(id)?.ask()
    }

    /// The listed Subagents that have finished, in the order they were seen.
    pub fn ended(&self) -> Vec<Uuid> {
        self.children
            .iter()
            .map(|child| child.id)
            .filter(|id| !self.unfinished.contains(id))
            .collect()
    }

    /// The Subagents of which the Client holds nothing and has asked for nothing, each with the
    /// Assignment the root last listed or announced for it.
    pub fn listed_only(&self) -> impl Iterator<Item = (Uuid, u32)> + '_ {
        self.children
            .iter()
            .filter(|child| matches!(child.held, Held::Listed { stale: None }))
            .map(|child| (child.id, child.assignment))
    }

    /// Whether a Subagent's turns are on the way.
    pub fn is_loading(&self) -> bool {
        self.children
            .iter()
            .any(|child| matches!(child.held, Held::Loading { .. }))
    }

    /// The Daemon answered the `turns` call `ask`.
    pub fn answered(&mut self, ask: RequestId, reply: TurnsReply) -> Answered {
        let Some(id) = self.asked(ask) else {
            return Answered::Not;
        };
        let paged = self.pages(id).map(|pages| pages.answered(reply));
        match paged {
            Some(Paged::Ask(call)) => return Answered::Ask(call),
            Some(Paged::Whole(snapshot)) => self.load(id, *snapshot),
            None => {}
        }
        // An answer that is not that Subagent's Session leaves it listed.
        if self.pages(id).is_some() {
            self.unload(id);
        }
        Answered::Loaded(id)
    }

    /// The Daemon refused call `ask`: its Subagent and, when its turns only moved, the call that
    /// starts it again. Without one it stays listed, with nothing held. `None` when `ask` is not
    /// one this waits on.
    pub fn refused(
        &mut self,
        ask: RequestId,
        error: &RpcError,
    ) -> Option<(Uuid, Option<ClientMessage>)> {
        let id = self.asked(ask)?;
        let again = self.pages(id).and_then(|pages| pages.refused(error));
        if again.is_none() {
            self.unload(id);
        }
        Some((id, again))
    }

    /// The assembly of Subagent `id`, while its turns are on the way.
    fn pages(&mut self, id: Uuid) -> Option<&mut Pages> {
        match &mut self.child_mut(id)?.held {
            Held::Loading { pages, .. } => Some(pages),
            Held::Listed { .. } | Held::Loaded(_) => None,
        }
    }

    /// Drops the Session of each loaded Subagent that has finished, which stays listed, and
    /// returns their ids.
    pub fn unload_finished(&mut self) -> Vec<Uuid> {
        let unfinished = &self.unfinished;
        self.children
            .iter_mut()
            // A copy on an Assignment the root has yet to announce is kept: the Daemon already
            // follows it, so the announcement brings no lines to rebuild it from.
            .filter(|child| {
                matches!(&child.held, Held::Loaded(copy)
                    if copy.delegation.assignment_number() <= child.assignment)
                    && !unfinished.contains(&child.id)
            })
            .map(|child| {
                child.held = Held::Listed { stale: None };
                child.id
            })
            .collect()
    }

    /// Leaves Subagent `id` listed, with nothing held.
    fn unload(&mut self, id: Uuid) {
        if let Some(child) = self.child_mut(id) {
            child.held = Held::Listed { stale: None };
        }
    }

    /// The Subagent asked for under `ask`.
    fn asked(&self, ask: RequestId) -> Option<Uuid> {
        self.children
            .iter()
            .find(
                |child| matches!(&child.held, Held::Loading { pages, .. } if pages.asked() == ask),
            )
            .map(|child| child.id)
    }

    fn child_mut(&mut self, id: Uuid) -> Option<&mut Child> {
        self.children.iter_mut().find(|child| child.id == id)
    }

    /// Follows the whole Session of listed Subagent `id`, as its last reply had it: the
    /// assignment it is on, and how its own log has it. One whose Session the Client already holds
    /// is replaced by this one, which is newer.
    fn load(&mut self, id: Uuid, snapshot: Snapshot) {
        let seq = snapshot.seq;
        let session = snapshot.into_session();
        let Some(delegation) = session.delegation().cloned() else {
            tracing::warn!(%id, "a loaded Subagent is not a delegated Session");
            return;
        };
        if session.id() != id {
            tracing::warn!(%id, "the daemon sent another Session");
            return;
        }
        let outcome = delegation.outcome().cloned();
        let running = self.unfinished.contains(&id);
        if let Some(child) = self.child_mut(id) {
            // A log can be behind the root, which has told how an ended one did.
            if running || outcome.is_some() {
                child.outcome = outcome;
            }
            child.held = Held::Loaded(Box::new(Loaded {
                delegation,
                replica: Replica::new(seq, session),
            }));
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
        // A running one's copy stays until its answer replaces it, so that what waits on the user
        // in it does not come and go.
        for child in &mut next.children {
            if next.unfinished.contains(&child.id)
                && let Some(old) = self.child_mut(child.id)
            {
                let stale = match std::mem::replace(&mut old.held, Held::Listed { stale: None }) {
                    Held::Loaded(copy) => Some(copy),
                    Held::Listed { stale } | Held::Loading { stale, .. } => stale,
                };
                child.held = Held::Listed { stale };
            }
        }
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

    /// As `subagents_unfinished`, not counting the Subagents in `others`. One whose Session is
    /// still on the way counts, ended or not, so that what it holds is shown first.
    pub fn subagents_unfinished_besides(&self, others: &HashSet<Uuid>) -> bool {
        !self.unfinished.is_subset(others)
            || self.unannounced_spawn()
            || self.children.iter().any(|child| {
                matches!(child.held, Held::Loading { .. }) && !others.contains(&child.id)
            })
    }

    /// The Subagents that have not ended, loaded or not.
    pub fn unfinished(&self) -> &HashSet<Uuid> {
        &self.unfinished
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

    /// The Subagents whose Session the Client holds, which it shows however they ended, in the
    /// order they were seen.
    pub fn subagents(&self) -> impl Iterator<Item = Subagent<'_>> {
        self.children.iter().filter_map(|child| {
            let running = self.unfinished.contains(&child.id);
            // An old copy of one that has since ended would be shown as ended without what it did
            // last, so it waits for the answer.
            let copy = match &child.held {
                Held::Loaded(copy) => copy,
                held => held.copy().filter(|_| running)?,
            };
            Some(Subagent {
                id: child.id,
                delegation: &copy.delegation,
                session: copy.replica.session(),
                work: if running {
                    Work::Running
                } else {
                    Work::Idle(child.outcome.as_ref())
                },
            })
        })
    }

    /// The Sessions whose calls may wait on the user: the root, and the Subagents that run. A
    /// Subagent that ended has nothing left to decide.
    pub fn waiting(&self) -> Waiting<'_> {
        let children = self
            .children
            .iter()
            .filter(|child| self.unfinished.contains(&child.id))
            .filter_map(|child| child.held.copy())
            .map(|copy| copy.replica.session())
            .collect();
        Waiting::new(self.root(), children)
    }

    /// Folds an update of the feed of Session `id`, and whether anything the Client shows
    /// changed. A Subagent's feed that lags or does not fold is a gap like the root's, so the
    /// Client attaches again and asks for the running Subagents (`ask_running`); a feed nobody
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
        let held = self.child_mut(id).map(|child| &mut child.held);
        if let Some(Held::Loading { pages, .. }) = held {
            match SessionUpdate::try_from(update) {
                Ok(update) => pages.apply(&update)?,
                Err(Unfollowable::Closed) => {}
                Err(Unfollowable::Lagged) => return Err(Gap::Lagged),
            }
            return Ok(false);
        }
        let Some(Held::Loaded(child)) = held else {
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
                let assignment = delegation.assignment_number();
                // Its feed follows with a `Created` line that fills in the whole Session.
                let joined = || {
                    Held::Loaded(Box::new(Loaded {
                        delegation: delegation.clone(),
                        replica: Replica::new(0, Session::default()),
                    }))
                };
                let newly_listed = match self.child_mut(*session_id) {
                    Some(child) => {
                        child.assignment = assignment;
                        match std::mem::replace(&mut child.held, Held::Listed { stale: None }) {
                            Held::Listed { stale: None } => {
                                child.held = joined();
                                true
                            }
                            // The join sends every line, of which the copy takes the later ones.
                            Held::Listed {
                                stale: Some(mut copy),
                            }
                            | Held::Loaded(mut copy) => {
                                copy.delegation = delegation.clone();
                                child.held = Held::Loaded(copy);
                                false
                            }
                            // The answer is newer than what the Daemon joins it with.
                            loading @ Held::Loading { .. } => {
                                child.held = loading;
                                false
                            }
                        }
                    }
                    None => {
                        self.children.push(Child {
                            id: *session_id,
                            assignment,
                            outcome: None,
                            held: joined(),
                        });
                        true
                    }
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
                if let Some(child) = self.child_mut(*session_id) {
                    let listed = child.assignment;
                    let folded = child
                        .held
                        .copy()
                        .and_then(|copy| copy.replica.session().delegation())
                        .map(DelegationMetadata::assignment_number);
                    // A report names the Assignment that ended; without one it is the one the
                    // root last told of. A copy can be ahead of an old end, which retires
                    // nothing. A failed write can leave its log behind, in which case the end
                    // still retires the follow.
                    let ended = context_breakdown.as_ref().map_or(listed, |(n, _)| *n);
                    if ended < listed.max(folded.unwrap_or(0)) {
                        return false;
                    }
                    if let Some((number, details)) = context_breakdown
                        && let Held::Loaded(copy) = &mut child.held
                        && folded == Some(*number)
                        && copy.replica.session().live().context_breakdown().is_none()
                    {
                        let mut session = copy.replica.session().clone();
                        session.live_mut().set_context_breakdown(details.clone());
                        copy.replica = Replica::new(copy.replica.seq(), session);
                        changed = true;
                    }
                    child.outcome = Some(outcome.clone());
                }
                self.unfinished.remove(session_id) || changed
            }
            LiveChange::Mode(_)
            | LiveChange::ExternalPermissions(_)
            | LiveChange::RuntimeCapabilities(_)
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

impl Child {
    /// Marks the Subagent asked for, and returns the call; `None` if it is already.
    fn ask(&mut self) -> Option<ClientMessage> {
        let stale = match std::mem::replace(&mut self.held, Held::Listed { stale: None }) {
            Held::Listed { stale } => stale,
            Held::Loaded(copy) => Some(copy),
            loading @ Held::Loading { .. } => {
                self.held = loading;
                return None;
            }
        };
        let (pages, call) = Pages::of(self.id);
        self.held = Held::Loading { pages, stale };
        Some(call)
    }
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
            Item::External(_) | Item::Tool(_) | Item::Response(_) | Item::Reasoning(_) => None,
        })
}
