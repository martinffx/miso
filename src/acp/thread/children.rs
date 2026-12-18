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

use crate::acp::convert::{self, Work};
use crate::acp::replicas::{Replicas, Subagent};
use crate::acp::sent::Sent;
use crate::agent::types::Session;

/// Whether the editor shows child threads, as it said when it initialized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::acp) enum Subagents {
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

pub(in crate::acp) struct Children {
    support: Subagents,
    /// Makes the paths of a Subagent's `edit` and `write` absolute, as the root's are.
    root: PathBuf,
    known: HashMap<Uuid, Known>,
}

impl Children {
    /// Nothing sent yet, as for a Session whose whole content is replayed.
    pub(in crate::acp) fn new(support: Subagents, root: PathBuf) -> Self {
        Self {
            support,
            root,
            known: HashMap::new(),
        }
    }

    /// The content `replicas` holds counts as sent, as for a Session resumed without a replay:
    /// each Subagent is still announced, and what it writes next goes out as what follows.
    pub(in crate::acp) fn primed(support: Subagents, root: PathBuf, replicas: &Replicas) -> Self {
        let mut children = Self::new(support, root);
        if support == Subagents::Supported {
            for child in replicas.subagents() {
                let sent = Sent::primed(children.root.clone(), child.session);
                children.known.insert(
                    child.id,
                    Known {
                        sent,
                        told: Told::Nothing,
                    },
                );
            }
        }
        children
    }

    /// The ACP session a call waiting in `session` is asked about on: the Subagent's own thread,
    /// or the root's when the editor shows no child threads. `editor_id` is the editor's id for
    /// the root.
    pub(in crate::acp) fn asked_on(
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
    pub(in crate::acp) fn compare(
        &mut self,
        replicas: &Replicas,
    ) -> Vec<(Option<Uuid>, SessionUpdate)> {
        let mut out = Vec::new();
        if self.support == Subagents::Unsupported {
            return out;
        }
        for child in replicas.subagents() {
            let known = self.known.entry(child.id).or_insert_with(|| Known {
                sent: Sent::new(self.root.clone()),
                told: Told::Nothing,
            });
            let now = Told::of(child.running);
            if known.told == Told::Nothing {
                out.push((None, announcement(&child, true)));
                known.told = now;
            }
            let content = known.sent.compare(child.session, &HashSet::new());
            out.extend(content.into_iter().map(|update| (Some(child.id), update)));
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
    let work = if child.running {
        Work::Running
    } else {
        Work::Idle(child.outcome)
    };
    convert::subagent_update(child.id, first.then_some(child.delegation), Some(work))
}
