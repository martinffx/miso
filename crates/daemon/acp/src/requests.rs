//! The requests the editor has open for what waits on the user, by the tool item each is about: a
//! call's approval or a set of questions. It sends nothing itself; it withdraws a request through
//! the cancellation handle it holds. A request is withdrawn once its item no longer waits as it was
//! asked, and an answer counts only for the request it answers. A Subagent's calls are asked about
//! as the root's are; only the root asks questions.

use std::collections::HashMap;

use agent_client_protocol::RequestCancellationHandle;
use uuid::Uuid;

use miso_client::Waiting;
use miso_core::question::ValidatedQuestionRequest;
use miso_core::tool::ApprovalRequest;
use miso_core::types::{ItemId, Session, ToolItem};

/// What was asked, as it was when the editor was asked.
pub(super) enum Kind {
    External,
    Approval(Box<ApprovalRequest>),
    Questions(Box<ValidatedQuestionRequest>),
}

enum Phase {
    /// Asked as request `ticket`, which tells it from an earlier one about the same item.
    Open {
        ticket: Uuid,
        handle: RequestCancellationHandle,
    },
    /// The editor answered, or the item was dealt with without asking it. Either way it is not
    /// asked again on this connection, whatever the answer was, so a call that still waits while
    /// the Daemon applies a decision is not asked twice.
    Answered,
}

struct Asked {
    kind: Kind,
    phase: Phase,
}

#[derive(Default)]
pub(super) struct Requests {
    open: HashMap<ItemId, Asked>,
}

impl Requests {
    /// Withdraws the requests whose call no longer waits on the user, or waits for something else.
    pub(super) fn withdraw_settled(&mut self, waiting: &Waiting) {
        let approvals: HashMap<ItemId, &ApprovalRequest> = waiting
            .approvals()
            .map(|(_, tool, approval)| (tool.id(), approval))
            .collect();
        let questions = waiting.questions();
        self.open.retain(|id, asked| {
            let keep = match &asked.kind {
                Kind::External => waiting
                    .external_permissions()
                    .any(|(_, request)| request.id == *id),
                Kind::Approval(was) => approvals.get(id).is_some_and(|now| *now == &**was),
                Kind::Questions(was) => holds(&questions, *id, was),
            };
            if !keep {
                asked.withdraw();
            }
            keep
        });
    }

    pub(super) fn unasked_external<'a>(
        &self,
        waiting: &Waiting<'a>,
    ) -> Vec<(&'a Session, &'a miso_core::types::ExternalPermission)> {
        waiting
            .external_permissions()
            .filter(|(_, r)| !self.open.contains_key(&r.id))
            .collect()
    }

    /// The calls that wait on the user and that the editor has not been asked about, with the
    /// Session each is in.
    pub(super) fn unasked<'a>(
        &self,
        waiting: &Waiting<'a>,
    ) -> Vec<(&'a Session, &'a ToolItem, &'a ApprovalRequest)> {
        waiting
            .approvals()
            .filter(|(_, tool, _)| !self.open.contains_key(&tool.id()))
            .collect()
    }

    /// The sets of questions that wait on the user and that the editor has not been asked about.
    pub(super) fn unasked_questions(
        &self,
        waiting: &Waiting,
    ) -> Vec<(ItemId, ValidatedQuestionRequest)> {
        let mut questions = waiting.questions();
        questions.retain(|(item, _)| !self.open.contains_key(item));
        questions
    }

    /// The editor was asked about `item`, which waits as `kind` says.
    pub(super) fn asked(
        &mut self,
        item: ItemId,
        ticket: Uuid,
        kind: Kind,
        handle: RequestCancellationHandle,
    ) {
        self.open.insert(
            item,
            Asked {
                kind,
                phase: Phase::Open { ticket, handle },
            },
        );
    }

    /// The questions `item` asks were dealt with without asking the editor: declined, or left to
    /// whoever else may answer them. They are not looked at again on this connection.
    pub(super) fn dealt_with(&mut self, item: ItemId, request: ValidatedQuestionRequest) {
        self.open.insert(
            item,
            Asked {
                kind: Kind::Questions(Box::new(request)),
                phase: Phase::Answered,
            },
        );
    }

    /// The editor answered request `ticket` about `item`: whether it is still open and the item
    /// still waits as it was asked. An answer that is late or for another request decides nothing.
    pub(super) fn answered(&mut self, waiting: &Waiting, item: ItemId, ticket: Uuid) -> bool {
        let Some(asked) = self.open.get_mut(&item) else {
            return false;
        };
        match asked.phase {
            Phase::Open { ticket: open, .. } if open == ticket => {}
            _ => return false,
        }
        asked.phase = Phase::Answered;
        match &asked.kind {
            Kind::External => waiting
                .external_permissions()
                .any(|(_, request)| request.id == item),
            Kind::Approval(approval) => waiting
                .approvals()
                .any(|(_, tool, now)| tool.id() == item && now == &**approval),
            Kind::Questions(request) => holds(&waiting.questions(), item, request),
        }
    }

    /// The connection dropped, which may have taken an answer with it: a call or question that
    /// still waits is asked again. A request that is open keeps its answer, held while away.
    pub(super) fn forget_answered(&mut self) {
        self.open
            .retain(|_, asked| matches!(asked.phase, Phase::Open { .. }));
    }

    /// Withdraws every open request, as when the thread ends.
    pub(super) fn withdraw_all(&mut self) {
        for (_, asked) in self.open.drain() {
            asked.withdraw();
        }
    }
}

/// Whether `questions` still has `item` waiting with `request`.
fn holds(
    questions: &[(ItemId, ValidatedQuestionRequest)],
    item: ItemId,
    request: &ValidatedQuestionRequest,
) -> bool {
    questions
        .iter()
        .any(|(id, now)| *id == item && now == request)
}

impl Asked {
    fn withdraw(&self) {
        if let Phase::Open { handle, .. } = &self.phase
            && let Err(error) = handle.cancel()
        {
            tracing::warn!(%error, "could not withdraw the editor's request");
        }
    }
}
