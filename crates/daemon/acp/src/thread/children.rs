//! What the editor has of each Subagent that it shows as a child thread: that it was announced,
//! what it was told it is doing, and what it was sent of its content. A Subagent is announced on
//! the root's thread before anything else is sent for it, and set idle after its last update.
//!
//! An editor that shows no child threads is sent nothing of the Subagents: each stays the tool
//! call it is on the root, and its approvals are asked there.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use agent_client_protocol::v1::schema::{ClientCapabilities, SessionId, SessionUpdate};
use uuid::Uuid;

use crate::convert;
use crate::sent::Sent;
use miso_client::{Replicas, Subagent, Work};
use miso_core::types::Session;

/// Whether the editor shows child threads, as it said when it initialized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Subagents {
    Supported,
    #[default]
    Unsupported,
}

impl From<&ClientCapabilities> for Subagents {
    fn from(capabilities: &ClientCapabilities) -> Self {
        if capabilities.subagents.is_some() {
            Self::Supported
        } else {
            Self::Unsupported
        }
    }
}

/// What the editor was last told of a Subagent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    /// Not announced yet.
    Nothing,
    Running,
    Idle,
}

impl Told {
    fn of(running: bool) -> Self {
        if running { Self::Running } else { Self::Idle }
    }
}

/// What the editor has of one Subagent.
struct Known {
    sent: Sent,
    told: Told,
}

pub(crate) struct Children {
    support: Subagents,
    /// Makes the paths of a Subagent's `edit` and `write` absolute, as the root's are.
    root: PathBuf,
    known: HashMap<Uuid, Known>,
    /// Those listed when the thread resumed and not seen since, each with the Assignment it was
    /// listed on: what it holds of that when it is first seen counts as sent.
    resumed: HashMap<Uuid, u32>,
}

impl Children {
    /// Nothing sent yet, as for a Session whose whole content is replayed.
    pub(crate) fn new(support: Subagents, root: PathBuf) -> Self {
        Self {
            support,
            root,
            known: HashMap::new(),
            resumed: HashMap::new(),
        }
    }

    /// The content the listed Subagents hold counts as sent, as for a Session resumed without a
    /// replay: each one is still announced, and what it writes next goes out as what follows.
    pub(crate) fn primed(support: Subagents, root: PathBuf, replicas: &Replicas) -> Self {
        let mut children = Self::new(support, root);
        children.resumed = replicas.listed_only().collect();
        children
    }

    /// Whether the editor shows anything of a Subagent.
    pub(crate) fn shows(&self) -> bool {
        self.support == Subagents::Supported
    }

    /// Lets go of the Session of Subagent `id`, which is dropped, keeping what the editor has.
    pub(crate) fn release(&mut self, id: Uuid) {
        if let Some(known) = self.known.get_mut(&id) {
            known.sent.release();
        }
    }

    /// The ACP session a call waiting in `session` is asked about on: the Subagent's own thread,
    /// or the root's when the editor shows no child threads. `editor_id` is the editor's id for
    /// the root.
    pub(crate) fn asked_on(
        &self,
        editor_id: &SessionId,
        root: Uuid,
        session: &Session,
    ) -> SessionId {
        match self.support {
            Subagents::Supported if session.id() != root => {
                SessionId::new(session.id().to_string())
            }
            _ => editor_id.clone(),
        }
    }

    /// What brings the editor level with the Subagents of `replicas`, in order: for each, its
    /// announcement, then its content, then its state if that changed. `None` is the root's
    /// session, and `Some` a Subagent's own.
    pub(crate) fn compare(&mut self, replicas: &Replicas) -> Vec<(Option<Uuid>, SessionUpdate)> {
        let mut out = Vec::new();
        if self.support == Subagents::Unsupported {
            return out;
        }
        for child in replicas.subagents() {
            let known = self.known.entry(child.id).or_insert_with(|| Known {
                sent: Sent::new(self.root.clone()),
                told: Told::Nothing,
            });
            let now = Told::of(matches!(child.work, Work::Running));
            if known.told == Told::Nothing {
                out.push((None, announcement(&child, true)));
                known.told = now;
            }
            // One the Daemon is joining holds nothing yet, which is not what it holds.
            if let Some(delegation) = child.session.delegation() {
                if let Some(listed) = self.resumed.remove(&child.id) {
                    let root = self.root.clone();
                    known.sent = if delegation.assignment_number() > listed {
                        let before = delegation.assistant_turns_at_start();
                        Sent::primed_before(root, child.session, before)
                    } else {
                        Sent::primed(root, child.session)
                    };
                }
                let content = known.sent.compare(child.session, &HashSet::new());
                out.extend(content.into_iter().map(|update| (Some(child.id), update)));
            }
            if known.told != now {
                out.push((None, announcement(&child, false)));
                known.told = now;
            }
        }
        out
    }
}

/// The update about `child` on the root's thread: its name when `first`, and what it is doing.
fn announcement(child: &Subagent<'_>, first: bool) -> SessionUpdate {
    convert::subagent_update(child.id, first.then_some(child.delegation), child.work)
}
