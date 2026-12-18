//! The requests the editor has open for what waits on the user, by the tool item each is about: a
//! call's approval or a set of questions. It sends nothing itself; it withdraws a request through
//! the cancellation handle it holds. A request is withdrawn once its item no longer waits as it was asked, and an answer counts only for the
//! request it answers.

use std::collections::HashMap;

use agent_client_protocol::RequestCancellationHandle;
use uuid::Uuid;

use crate::agent::question::ValidatedQuestionRequest;
use crate::agent::types::{ItemId, Session, ToolItem};
use crate::tool::ApprovalRequest;

/// What was asked, as it was when the editor was asked.
pub(super) enum Kind {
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
    /// asked again, whatever the answer was, so a call that still waits while the Daemon applies
    /// a decision is not asked twice.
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

/// The calls that wait on the user, not those under Review, nor those the loop is about to put
/// under it: with Auto Approval on, a call is committed waiting and `Manual`, and its review
/// begins in the loop's next commit.
fn waiting(root: &Session) -> impl Iterator<Item = (&ToolItem, &ApprovalRequest)> {
    let reviewed = root.auto_approval();
    root.awaiting_approvals()
        .into_iter()
        .filter(move |tool| !(reviewed && tool.awaits_review()))
        .filter_map(|tool| Some((tool, tool.approval()?)))
}

impl Requests {
    /// Withdraws the requests whose call no longer waits on the user, or waits for something else.
    pub(super) fn withdraw_settled(&mut self, root: &Session) {
        let approvals: HashMap<ItemId, &ApprovalRequest> = waiting(root)
            .map(|(tool, approval)| (tool.id(), approval))
            .collect();
        let questions = root.asked_questions();
        self.open.retain(|id, asked| {
            let keep = match &asked.kind {
                Kind::Approval(was) => approvals.get(id).is_some_and(|now| *now == &**was),
                Kind::Questions(was) => holds(&questions, *id, was),
            };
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

    /// The sets of questions that wait on the user and that the editor has not been asked about.
    pub(super) fn unasked_questions(
        &self,
        root: &Session,
    ) -> Vec<(ItemId, ValidatedQuestionRequest)> {
        let mut questions = root.asked_questions();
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
    /// whoever else may answer them. They are not looked at again while they wait.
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
    pub(super) fn answered(&mut self, root: &Session, item: ItemId, ticket: Uuid) -> bool {
        let Some(asked) = self.open.get_mut(&item) else {
            return false;
        };
        match asked.phase {
            Phase::Open { ticket: open, .. } if open == ticket => {}
            _ => return false,
        }
        asked.phase = Phase::Answered;
        match &asked.kind {
            Kind::Approval(approval) => {
                waiting(root).any(|(tool, now)| tool.id() == item && now == &**approval)
            }
            Kind::Questions(request) => holds(&root.asked_questions(), item, request),
        }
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
