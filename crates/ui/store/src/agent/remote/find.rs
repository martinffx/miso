//! The `find` the Transcript has out, if any.

use super::*;
use miso_client::FindParams;
use miso_core::find::{Found, Query};

/// Where the search the Transcript asked the Daemon for has got to.
#[derive(Debug, PartialEq)]
pub(super) enum Finding {
    Idle,
    /// `find` is out under this id; an answer to an earlier one is not wanted.
    Asked(RequestId),
    /// The answer: `None` when the call did not get one.
    Answered(RequestId, Option<Found>),
}

impl Remote {
    /// Asks for the matches in `session_id`, in place of any search before it. `None` when the
    /// Daemon cannot be asked.
    pub(in crate::agent) fn find(&mut self, session_id: Uuid, query: Query) -> Option<RequestId> {
        self.finding = Finding::Idle;
        if !self.connection.reaches_daemon() {
            return None;
        }
        let id = Uuid::new_v4();
        let call = ClientCall::Find(FindParams { session_id, query });
        self.write(id, call).ok()?;
        self.finding = Finding::Asked(id);
        Some(id)
    }

    /// The answer to `id`, once it came: `Some(None)` when there will be none.
    pub(in crate::agent) fn take_found(&mut self, id: RequestId) -> Option<Option<Found>> {
        match std::mem::replace(&mut self.finding, Finding::Idle) {
            Finding::Answered(of, found) if of == id => Some(found),
            other => {
                self.finding = other;
                None
            }
        }
    }

    /// Gives up the search that is out. The Protocol has no cancel: a later `find` cancels the
    /// one before, so this sends one of no Session, which the Daemon refuses without reading
    /// anything.
    pub(in crate::agent) fn cancel_find(&mut self) {
        if !matches!(self.finding, Finding::Asked(_)) {
            return;
        }
        self.finding = Finding::Idle;
        if let Ok(query) = Query::try_from("cancel".to_owned()) {
            let session_id = Uuid::nil();
            let call = ClientCall::Find(FindParams { session_id, query });
            // A connection that cannot take it has ended the search already.
            let _ = self.write(Uuid::new_v4(), call);
        }
    }

    /// Whether `id` is the search that is out, which `found` then answers.
    pub(super) fn find_answered(&mut self, id: RequestId, found: Option<Found>) -> bool {
        let asked = self.finding == Finding::Asked(id);
        if asked {
            self.finding = Finding::Answered(id, found);
        }
        asked
    }

    /// A search in flight when the connection drops gets no answer.
    pub(super) fn abandon_find(&mut self) {
        if let Finding::Asked(id) = self.finding {
            self.finding = Finding::Answered(id, None);
        }
    }
}
