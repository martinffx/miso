//! Which Subagents the root has, and which of their Sessions the store asks for. The root's
//! Snapshot only lists them: a running one is asked for at once, and a finished one when it is
//! viewed or chosen in the Context tab. A Session that arrived is the Subagent's copy
//! (`children.rs`); what is held here is everything else about it.
//!
//! Looking at a Subagent is not something the user sends, so it wakes no stopped Daemon: it says
//! why it could not load, and the Snapshot a wake opens asks for it.

use super::{Copies, DAEMON_STOPPED_REFUSAL, Recovery, Remote, children};
use miso_client::{ListedState, ListedSubagent, Paged, Pages, RpcError, TurnsReply};
use miso_core::protocol::RequestId;
use miso_core::types::Session;
use std::sync::Arc;
use uuid::Uuid;

/// A Subagent as the root lists it, and where the ask for its Session has got to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subagent {
    pub(crate) listed: ListedSubagent,
    pub(crate) fetch: Fetch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fetch {
    /// Not asked for.
    Idle,
    /// The root announced it: the Daemon sends its lines without being asked.
    Joining,
    /// A `turns` call for it is out under this id.
    Asking(RequestId),
    /// The Daemon would not load it, with its reason.
    Failed(Arc<str>),
}

impl Subagent {
    fn is_running(&self) -> bool {
        matches!(self.listed.state, ListedState::Running { .. })
    }

    /// Whether `copy` is of the Assignment this entry says ended, and so cannot have changed.
    fn ended_as(&self, copy: &Session) -> bool {
        !self.is_running()
            && copy.delegation().is_some_and(|delegation| {
                delegation.is_settled()
                    && delegation.assignment_number() == self.listed.assignment_number
            })
    }
}

impl Remote {
    /// The Subagents the root lists. A new `Arc` whenever one of them changes.
    pub(crate) fn subagents(&self) -> &Arc<Vec<Subagent>> {
        &self.subagents
    }

    /// Whether the root lists `id` as a Subagent, its Session held or not.
    pub(super) fn lists(&self, id: Uuid) -> bool {
        self.subagent(id).is_some() || self.child(id).is_some()
    }

    fn subagent(&self, id: Uuid) -> Option<&Subagent> {
        self.subagents
            .iter()
            .find(|entry| entry.listed.session_id == id)
    }

    /// Changes the entry of `id`, keeping the `Arc` when nothing changes.
    pub(super) fn update_subagent(&mut self, id: Uuid, change: impl FnOnce(&mut Subagent)) {
        let Some(index) = self
            .subagents
            .iter()
            .position(|entry| entry.listed.session_id == id)
        else {
            return;
        };
        let mut next = self.subagents[index].clone();
        change(&mut next);
        if next != self.subagents[index] {
            Arc::make_mut(&mut self.subagents)[index] = next;
        }
    }

    /// `id` is the Viewed Agent. Asks for its Session when the view moves to it, so viewing a
    /// Subagent that failed to load tries again.
    pub(crate) fn view_subagent(&mut self, id: Option<Uuid>) {
        if std::mem::replace(&mut self.viewed, id) != id
            && let Some(id) = id
        {
            self.request(id);
        }
    }

    /// `id` is the Subagent chosen in the Context tab.
    pub(crate) fn choose_subagent(&mut self, id: Option<Uuid>) {
        self.chosen = id;
        if let Some(id) = id {
            self.request(id);
        }
    }

    /// Asks for `id` unless its Session is held or already on its way.
    fn request(&mut self, id: Uuid) {
        let on_its_way =
            |entry: &Subagent| matches!(entry.fetch, Fetch::Asking(_) | Fetch::Joining);
        // During a re-attach the Snapshot's fold asks for what is viewed.
        if self.recovery != Recovery::Following
            || self.child(id).is_some()
            || self.subagent(id).is_none_or(on_its_way)
        {
            return;
        }
        if !self.connection.reaches_daemon() {
            let reason = if self.connection.is_stopped() {
                DAEMON_STOPPED_REFUSAL
            } else {
                "the daemon is not reachable"
            };
            self.load_failed(id, reason);
            return;
        }
        self.ask(id);
    }

    pub(super) fn ask(&mut self, subagent_id: Uuid) {
        let (pages, call) = Pages::of(subagent_id);
        // A call that cannot be sent leaves it unasked: the reconnect that follows asks.
        if self.write_unasked(call.id, call.call) {
            self.loading.insert(subagent_id, pages);
            self.update_subagent(subagent_id, |entry| entry.fetch = Fetch::Asking(call.id));
        }
    }

    /// The Subagent whose `turns` call `id` is out.
    fn asked(&self, id: RequestId) -> Option<&Subagent> {
        self.subagents
            .iter()
            .find(|entry| entry.fetch == Fetch::Asking(id))
    }

    /// No answer is coming for what is on its way, or for what is viewed or chosen while the root
    /// attaches: one with no Session says `reason` instead of loading, and one with a copy keeps
    /// it.
    pub(super) fn abandon_subagents(&mut self, reason: &str) {
        let (viewed, chosen) = (self.viewed, self.chosen);
        let waiting: Vec<Uuid> = self
            .subagents
            .iter()
            .filter(|entry| match entry.fetch {
                Fetch::Asking(_) | Fetch::Joining => true,
                Fetch::Idle => {
                    let id = Some(entry.listed.session_id);
                    viewed == id || chosen == id
                }
                Fetch::Failed(_) => false,
            })
            .map(|entry| entry.listed.session_id)
            .collect();
        for id in waiting {
            if self.child(id).is_some() {
                self.update_subagent(id, |entry| entry.fetch = Fetch::Idle);
            } else {
                self.load_failed(id, reason);
            }
        }
    }

    /// Takes the Subagents an attach listed, and keeps the copies held that still stand. A running, viewed or chosen Subagent keeps its copy until
    /// the answer replaces it, settled if the list says it ended, since the root's total then
    /// counts it; a finished one keeps a copy of the Assignment that ended, which cannot have
    /// changed. Returns the ids still to ask for: the running, viewed and chosen.
    pub(super) fn list_subagents(&mut self, listed: Vec<ListedSubagent>) -> Vec<Uuid> {
        let held = std::mem::take(&mut self.copies);
        self.loading.clear();
        self.subagents = Arc::new(
            listed
                .into_iter()
                .map(|listed| Subagent {
                    listed,
                    fetch: Fetch::Idle,
                })
                .collect(),
        );
        let (viewed, chosen) = (self.viewed, self.chosen);
        let wanted = |entry: &Subagent| {
            let id = Some(entry.listed.session_id);
            entry.is_running() || viewed == id || chosen == id
        };
        let mut followed = children::Followed::new();
        let mut copies = Copies::default();
        for copy in held.iter() {
            let id = copy.id();
            let Some(entry) = self.subagent(id) else {
                continue;
            };
            let seq = self.children.get(&id).map_or(0, children::Cursor::seq);
            let cursor = if wanted(entry) {
                children::Cursor::Following(seq)
            } else if entry.ended_as(copy) {
                children::Cursor::Retired(seq)
            } else {
                continue;
            };
            copies.put(children::settled_by_root(copy.clone(), &entry.listed));
            followed.insert(id, cursor);
        }
        self.children = followed;
        self.copies = copies;
        self.subagents
            .iter()
            .filter(|entry| wanted(entry))
            .map(|entry| entry.listed.session_id)
            .collect()
    }

    /// The answer to call `id`, if the store still asks under it: once the Session is whole it
    /// becomes the Subagent's copy and is followed from the line it was last read at.
    pub(super) fn subagent_answered(&mut self, id: RequestId, reply: TurnsReply) {
        let Some(entry) = self.asked(id) else {
            return;
        };
        let (subagent_id, listed) = (entry.listed.session_id, entry.listed.clone());
        let Some(pages) = self.loading.get_mut(&subagent_id) else {
            return;
        };
        let snapshot = match pages.answered(reply) {
            Paged::Ask(call) => {
                if self.write_unasked(call.id, call.call) {
                    self.update_subagent(subagent_id, |entry| entry.fetch = Fetch::Asking(call.id));
                }
                return;
            }
            Paged::Whole(snapshot) => *snapshot,
        };
        self.loading.remove(&subagent_id);
        let (seq, session) = (snapshot.seq, snapshot.into_session());
        let installed = (session.id() == subagent_id)
            .then(|| children::install_one(&mut self.copies, &listed, seq, session))
            .flatten();
        match installed {
            Some(cursor) => {
                self.children.insert(subagent_id, cursor);
                self.update_subagent(subagent_id, |entry| entry.fetch = Fetch::Idle);
            }
            None => self.load_failed(subagent_id, "the daemon sent another Session"),
        }
    }

    /// The Daemon refused call `id`. Returns whether it asked for a Subagent.
    pub(super) fn subagent_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        let Some(entry) = self.asked(id) else {
            return false;
        };
        let subagent_id = entry.listed.session_id;
        let again = self
            .loading
            .get_mut(&subagent_id)
            .and_then(|pages| pages.refused(error));
        match again {
            Some(call) => {
                if self.write_unasked(call.id, call.call) {
                    self.update_subagent(subagent_id, |entry| entry.fetch = Fetch::Asking(call.id));
                }
            }
            None => {
                tracing::warn!(%subagent_id, %error, "a Subagent's Session could not be loaded");
                self.load_failed(subagent_id, &error.to_string());
            }
        }
        true
    }

    /// Drops any copy of `id`, which nothing follows now, and keeps why it could not be loaded.
    fn load_failed(&mut self, id: Uuid, reason: &str) {
        self.loading.remove(&id);
        self.children.remove(&id);
        self.copies.remove(id);
        self.update_subagent(id, |entry| entry.fetch = Fetch::Failed(reason.into()));
    }
}
