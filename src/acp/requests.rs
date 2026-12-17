//! The requests the editor has open for what waits on the user, by the tool item each is about.
//! No IO: the owner sends and cancels them. A request is withdrawn once its item no longer waits
//! as it was asked, and an answer counts only for the request it answers.

use std::collections::{HashMap, HashSet};

use agent_client_protocol::RequestCancellationHandle;
use uuid::Uuid;

use crate::agent::protocol::{Reply, RequestId};
use crate::agent::types::{ItemId, Session, ToolItem};
use crate::tool::ApprovalRequest;

/// What was asked, as it was when the editor was asked.
enum Kind {
    Approval(Box<ApprovalRequest>),
}

enum Phase {
    Open(RequestCancellationHandle),
    /// The editor answered. The item is not asked again, whatever the answer was, so a call that
    /// still waits while the Daemon applies a decision is not asked twice.
    Answered,
}

struct Asked {
    /// Tells this request from an earlier one about the same item.
    ticket: Uuid,
    kind: Kind,
    phase: Phase,
}

#[derive(Default)]
pub(super) struct Requests {
    open: HashMap<ItemId, Asked>,
    /// The decisions sent, whose replies are only logged.
    deciding: HashSet<RequestId>,
}

/// The calls that wait on the user, not those under Review.
fn waiting(root: &Session) -> impl Iterator<Item = (&ToolItem, &ApprovalRequest)> {
    root.awaiting_approvals()
        .into_iter()
        .filter_map(|tool| Some((tool, tool.approval()?)))
}

impl Requests {
    /// Withdraws the requests whose call no longer waits on the user, or waits for something else.
    pub(super) fn withdraw_settled(&mut self, root: &Session) {
        let still: HashMap<ItemId, &ApprovalRequest> = waiting(root)
            .map(|(tool, approval)| (tool.id(), approval))
            .collect();
        self.open.retain(|id, asked| {
            let Kind::Approval(asked_about) = &asked.kind;
            let keep = still.get(id).is_some_and(|now| *now == &**asked_about);
            if !keep {
                asked.withdraw();
            }
            keep
        });
    }

    /// The calls that wait on the user and that the editor has not been asked about.
    pub(super) fn unasked<'a>(
        &self,
        root: &'a Session,
    ) -> Vec<(&'a ToolItem, &'a ApprovalRequest)> {
        waiting(root)
            .filter(|(tool, _)| !self.open.contains_key(&tool.id()))
            .collect()
    }

    /// The editor was asked about `item`, which waits as `approval` says.
    pub(super) fn asked(
        &mut self,
        item: ItemId,
        ticket: Uuid,
        approval: &ApprovalRequest,
        handle: RequestCancellationHandle,
    ) {
        self.open.insert(
            item,
            Asked {
                ticket,
                kind: Kind::Approval(Box::new(approval.clone())),
                phase: Phase::Open(handle),
            },
        );
    }

    /// The editor answered request `ticket` about `item`. What it asked, when the request is still
    /// open and the call still waits as it was asked; nothing for an answer that is late or for
    /// another request, which decide nothing.
    pub(super) fn answered(
        &mut self,
        root: &Session,
        item: ItemId,
        ticket: Uuid,
    ) -> Option<ApprovalRequest> {
        let asked = self.open.get_mut(&item)?;
        if asked.ticket != ticket || !matches!(asked.phase, Phase::Open(_)) {
            return None;
        }
        asked.phase = Phase::Answered;
        let Kind::Approval(approval) = &asked.kind;
        waiting(root)
            .any(|(tool, now)| tool.id() == item && now == &**approval)
            .then(|| (**approval).clone())
    }

    /// A decision was sent as request `id`.
    pub(super) fn deciding(&mut self, id: RequestId) {
        self.deciding.insert(id);
    }

    /// The Daemon answered a decision: one it refused, because another Client decided first or the
    /// call moved on, changes nothing here.
    pub(super) fn replied(&mut self, id: RequestId, reply: &Reply) {
        if self.deciding.remove(&id) && !matches!(reply, Reply::Accepted { .. }) {
            tracing::info!(?reply, "the daemon did not take the editor's decision");
        }
    }

    /// The Daemon refused a call that was a decision.
    pub(super) fn refused(&mut self, id: RequestId, error: &impl std::fmt::Display) {
        if self.deciding.remove(&id) {
            tracing::info!(%error, "the daemon did not take the editor's decision");
        }
    }

    /// Withdraws every open request, as when the thread ends.
    pub(super) fn withdraw_all(&mut self) {
        for (_, asked) in self.open.drain() {
            asked.withdraw();
        }
    }
}

impl Asked {
    fn withdraw(&self) {
        if let Phase::Open(handle) = &self.phase
            && let Err(error) = handle.cancel()
        {
            tracing::warn!(%error, "could not withdraw the editor's request");
        }
    }
}
