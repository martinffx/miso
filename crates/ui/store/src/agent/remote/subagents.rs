//! Which Subagents the root has, and which of their Sessions the store asks for. The root's
//! Snapshot only lists them: a running one is asked for at once, and a finished one when it is
//! viewed or chosen in the Context tab. What arrives of its Session is the Subagent's Window
//! (`children.rs`); what is held here is everything else about it.
//!
//! Looking at a Subagent is not something the user sends, so it wakes no stopped Daemon: it says
//! why it could not load, and the Snapshot a wake opens asks for it.

use super::{DAEMON_STOPPED_REFUSAL, Recovery, Remote};
use miso_client::{ListedState, ListedSubagent, Window};
use miso_core::protocol::RequestId;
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

    /// Whether `window` is of the Assignment this entry says ended, and so cannot have changed.
    fn ended_as(&self, window: &Window) -> bool {
        !self.is_running()
            && window.delegation().is_some_and(|delegation| {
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

    pub(super) fn subagent(&self, id: Uuid) -> Option<&Subagent> {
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

    /// Asks for `id` unless its Session is held or already on its way. A held one is asked for
    /// what viewing it needs and its Window lacks.
    fn request(&mut self, id: Uuid) {
        // During a re-attach the Snapshot's fold asks for what is viewed.
        if self.recovery != Recovery::Following {
            return;
        }
        if self.child(id).is_some() {
            if self.connection.reaches_daemon() {
                self.open_up(id);
            }
            return;
        }
        let on_its_way =
            |entry: &Subagent| matches!(entry.fetch, Fetch::Asking(_) | Fetch::Joining);
        if self.subagent(id).is_none_or(on_its_way) {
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
        // A call that cannot be sent leaves it unasked: the reconnect that follows asks.
        self.ask_opening(id);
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

    /// Takes the Subagents an attach listed, and keeps the Windows held that still stand. A
    /// running, viewed or chosen Subagent keeps its Window until the answer replaces it, settled if
    /// the list says it ended, since the root's total then counts it; a finished one keeps a Window
    /// of the Assignment that ended, which cannot have changed. Returns the ids still to ask for:
    /// the running, viewed and chosen.
    pub(super) fn list_subagents(&mut self, listed: Vec<ListedSubagent>) -> Vec<Uuid> {
        // The order the copies were first held in, which the prompts take.
        let order = std::mem::take(&mut self.copies);
        let mut held = std::mem::take(&mut self.windows);
        self.following.clear();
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
        let mut kept = Vec::new();
        for id in order.iter().map(|copy| copy.id()) {
            let (Some(entry), Some(window)) = (self.subagent(id), held.remove(&id)) else {
                continue;
            };
            if wanted(entry) {
                kept.push((id, window, true));
            } else if entry.ended_as(&window) {
                kept.push((id, window, false));
            }
        }
        for (id, window, followed) in kept {
            self.windows.insert(id, window);
            if followed {
                self.following.insert(id);
            }
            self.settle_by_root(id);
            self.publish_copy(id);
        }
        self.subagents
            .iter()
            .filter(|entry| wanted(entry))
            .map(|entry| entry.listed.session_id)
            .collect()
    }

    /// Drops any Window of `id`, which nothing follows now, and keeps why it could not be loaded.
    pub(super) fn load_failed(&mut self, id: Uuid, reason: &str) {
        self.pulls.remove(&id);
        self.following.remove(&id);
        self.windows.remove(&id);
        self.copies.remove(id);
        self.update_subagent(id, |entry| entry.fetch = Fetch::Failed(reason.into()));
    }
}
