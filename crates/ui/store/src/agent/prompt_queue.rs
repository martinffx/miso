//! What is waiting on the user, derived from session snapshots and nothing else.
//!
//! [`waiting_sessions`] is a pure function over the root snapshot and each child snapshot.
//! [`PromptQueue`] is the only local state: the order in which sessions first had something
//! waiting, and the decisions and replies already sent that no snapshot reflects yet.

use std::collections::HashSet;

use miso_core::types::{Excerpt, ExternalPermission, ItemId};

/// Which session a prompt belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Owner {
    Root(uuid::Uuid),
    Child(uuid::Uuid),
}

/// One call waiting for the user's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalCall {
    pub tool_item_id: ItemId,
    pub request: miso_core::tool::ApprovalRequest,
    pub escalation_reason: Option<miso_core::types::ReviewReason>,
}

/// Every call of one session waiting for a decision, in call order.
pub(crate) type WaitingCalls = Vec<ApprovalCall>;

/// A question waiting for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingQuestion {
    pub id: miso_core::protocol::QuestionId,
    pub request: miso_core::question::ValidatedQuestionRequest,
}

/// What one session has waiting: its calls first, then each asked question in call order. Never
/// empty: [`waiting_sessions`] only builds one when something waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitingSession {
    pub owner: Owner,
    pub calls: WaitingCalls,
    pub external: Vec<ExternalPermission>,
    pub questions: Vec<WaitingQuestion>,
    review: Option<uuid::Uuid>,
}

impl WaitingSession {
    /// What the session shows first: its calls come before its questions.
    fn kind(&self) -> WaitingKind {
        if !self.calls.is_empty() || !self.external.is_empty() {
            WaitingKind::Approval
        } else if !self.questions.is_empty() {
            WaitingKind::Question
        } else {
            WaitingKind::PlanReview
        }
    }

    fn item_ids(&self) -> impl Iterator<Item = ItemId> + '_ {
        let calls = self.calls.iter().map(|call| call.tool_item_id);
        let questions = self
            .questions
            .iter()
            .map(|question| question.id.tool_item_id);
        calls
            .chain(self.external.iter().map(|p| p.id))
            .chain(questions)
            .chain(self.review)
    }
}

fn waiting_session(owner: Owner, session: &Excerpt) -> Option<WaitingSession> {
    let calls: WaitingCalls = session
        .awaiting_approvals()
        .into_iter()
        .filter_map(|tool| {
            let escalation_reason = match tool.review() {
                Some(miso_core::types::GateReview::Escalated(reason)) => Some(reason.clone()),
                _ => None,
            };
            Some(ApprovalCall {
                tool_item_id: tool.id(),
                request: tool.approval()?.clone(),
                escalation_reason,
            })
        })
        .collect();
    let questions: Vec<WaitingQuestion> = session
        .asked_questions()
        .into_iter()
        .map(|(tool_item_id, request)| WaitingQuestion {
            id: miso_core::protocol::QuestionId {
                session_id: session.id(),
                tool_item_id,
            },
            request,
        })
        .collect();
    let review = match owner {
        Owner::Root(_) => session.plan_review().map(|plan| plan.review_id),
        Owner::Child(_) => None,
    };
    let external = session.live().external_permissions();
    (!external.is_empty() || !calls.is_empty() || !questions.is_empty() || review.is_some())
        .then_some(WaitingSession {
            review,
            owner,
            calls,
            external: external.as_ref().clone(),
            questions,
        })
}

/// The sessions with something waiting: the root first, then each child in the order given.
pub(crate) fn waiting_sessions<'a>(
    root: &Excerpt,
    children: impl IntoIterator<Item = &'a Excerpt>,
) -> Vec<WaitingSession> {
    std::iter::once((Owner::Root(root.id()), root))
        .chain(
            children
                .into_iter()
                .map(|child| (Owner::Child(child.id()), child)),
        )
        .filter_map(|(owner, session)| waiting_session(owner, session))
        .collect()
}

/// Whether the user's decision or reply for an item is on its way to the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    Open,
    Sent,
}

/// What the Agent waits on the user for: a call's approval or a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingKind {
    Approval,
    Question,
    PlanReview,
}

/// The session to prompt for, with each item marked [`ItemState::Sent`] or `Open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptHead {
    pub owner: Owner,
    pub calls: Vec<(ApprovalCall, ItemState)>,
    pub external: Vec<(ExternalPermission, ItemState)>,
    pub questions: Vec<(WaitingQuestion, ItemState)>,
}

impl PromptHead {
    /// The question the prompt shows once the head has no call waiting: the first one still
    /// open, else the first. The head's calls come first.
    pub fn shown_question(&self) -> Option<&(WaitingQuestion, ItemState)> {
        if !self.calls.is_empty() || !self.external.is_empty() {
            return None;
        }
        self.questions
            .iter()
            .find(|(_, state)| *state == ItemState::Open)
            .or(self.questions.first())
    }

    /// Whether any of its items already has a decision or reply on its way.
    pub fn has_sent(&self) -> bool {
        self.calls
            .iter()
            .any(|(_, state)| *state == ItemState::Sent)
            || self
                .external
                .iter()
                .any(|(_, state)| *state == ItemState::Sent)
            || self
                .questions
                .iter()
                .any(|(_, state)| *state == ItemState::Sent)
    }
}

/// The prompt queue the Agent Store holds: the sessions in the order they first had something
/// waiting, and one overlay of decisions and replies already sent, keyed by item.
///
/// Snapshots say what waits. The overlay only says which of those items the user has already
/// answered, so an entry is dropped as soon as a snapshot stops listing the item or the agent
/// rejects the answer. A generic error clears nothing.
#[derive(Debug, Clone, Default)]
pub(crate) struct PromptQueue {
    waiting: Vec<WaitingSession>,
    sent: HashSet<ItemId>,
}

impl PromptQueue {
    /// Takes the latest snapshots' waiting sessions. Sessions keep the order in which they first
    /// waited, including while every one of their items is sent.
    pub(crate) fn observe(&mut self, mut waiting: Vec<WaitingSession>) {
        let listed: HashSet<ItemId> = waiting.iter().flat_map(WaitingSession::item_ids).collect();
        self.sent.retain(|id| listed.contains(id));

        let previous = std::mem::take(&mut self.waiting);
        waiting.sort_by_key(|session| {
            previous
                .iter()
                .position(|p| p.owner == session.owner)
                .unwrap_or(usize::MAX)
        });
        self.waiting = waiting;
    }

    /// Records that the decision or reply for `id` was sent.
    pub(crate) fn mark_sent(&mut self, id: ItemId) {
        self.sent.insert(id);
    }

    /// Reopens `id` after the agent rejected the decision or reply for it.
    pub(crate) fn reject(&mut self, id: ItemId) {
        self.sent.remove(&id);
    }

    /// Whether a snapshot lists item `id` as waiting.
    pub(crate) fn lists(&self, id: ItemId) -> bool {
        self.waiting
            .iter()
            .any(|session| session.item_ids().any(|listed| listed == id))
    }

    /// How many sessions have something waiting.
    pub(crate) fn sessions_waiting(&self) -> usize {
        self.waiting.len()
    }

    /// What the session to prompt for shows first, without copying its items: its calls come
    /// before its questions. `None` when nothing waits.
    pub(crate) fn waiting_kind(&self) -> Option<WaitingKind> {
        self.waiting.first().map(WaitingSession::kind)
    }

    /// Whether an item still waits on the user: listed and not yet answered.
    pub(crate) fn waits_on_user(&self) -> bool {
        self.waiting
            .iter()
            .flat_map(WaitingSession::item_ids)
            .any(|id| !self.sent.contains(&id))
    }

    /// The queued review version and whether it has a decision in flight.
    pub(crate) fn review(&self) -> Option<(uuid::Uuid, ItemState)> {
        let session = self.waiting.first()?;
        if session.kind() != WaitingKind::PlanReview {
            return None;
        }
        let id = session.review?;
        Some((
            id,
            if self.sent.contains(&id) {
                ItemState::Sent
            } else {
                ItemState::Open
            },
        ))
    }

    /// The session to prompt for, or `None` when nothing waits.
    pub(crate) fn head(&self) -> Option<PromptHead> {
        let session = self.waiting.first()?;
        let state = |id| {
            if self.sent.contains(&id) {
                ItemState::Sent
            } else {
                ItemState::Open
            }
        };
        Some(PromptHead {
            owner: session.owner,
            external: session
                .external
                .iter()
                .map(|p| (p.clone(), state(p.id)))
                .collect(),
            calls: session
                .calls
                .iter()
                .map(|call| (call.clone(), state(call.tool_item_id)))
                .collect(),
            questions: session
                .questions
                .iter()
                .map(|question| (question.clone(), state(question.id.tool_item_id)))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests;
