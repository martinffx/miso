//! Which question (if any) the UI is currently presenting, and whether the
//! user's reply to it is already in flight.
//!
//! "Submitted" is only meaningful while a question is active, so the state is
//! one enum rather than an `Option<QuestionId>` next to a `bool`. Transitions
//! are methods, so the invalid pair (submitted with no question) cannot be
//! built. `Model` owns the side effects (mounting the panel, focus, sending).

use crate::agent::protocol::QuestionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum QuestionState {
    #[default]
    Idle,
    /// Shown and awaiting the user's reply.
    Presented(QuestionId),
    /// The reply was sent; awaiting completion, failure or withdrawal.
    Submitted(QuestionId),
}

impl QuestionState {
    pub(super) fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub(super) fn is_active_id(&self, id: QuestionId) -> bool {
        matches!(self, Self::Presented(active) | Self::Submitted(active) if *active == id)
    }

    /// True only when `id` is presented and has not been replied to yet.
    pub(super) fn accepts_reply(&self, id: QuestionId) -> bool {
        matches!(self, Self::Presented(active) if *active == id)
    }

    pub(super) fn present(&mut self, id: QuestionId) {
        *self = Self::Presented(id);
    }

    /// Marks the presented question as replied to; a no-op otherwise.
    pub(super) fn submit(&mut self) {
        if let Self::Presented(id) = *self {
            *self = Self::Submitted(id);
        }
    }

    /// A failed reply lets the user answer again; a no-op otherwise.
    pub(super) fn reopen(&mut self) {
        if let Self::Submitted(id) = *self {
            *self = Self::Presented(id);
        }
    }

    /// Returns whether a question was active.
    pub(super) fn clear(&mut self) -> bool {
        std::mem::take(self).is_active()
    }
}
