//! The request scope of a Live Session: a `Command::Request`'s commits are held and written as one
//! batch carrying its id, then the one reply is sent and indexed so a retry gets it again.

use super::{LiveSession, Written, lock};
use crate::session_store::log::{LogError, RequestId};
use miso_core::protocol::{Outcome, Reply, ReplySender};
use miso_core::types::event::{Rejection, SessionEvent, SessionField};
use miso_core::types::{Continuation, Session};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

/// What the index knows of a request.
pub(super) enum Known {
    /// Suspended: a retry waits here and gets the same final reply as the original.
    Pending(Vec<ReplySender>),
    Settled(Reply),
}

/// What each request was answered, shared with the sends that run off the runtime's threads.
pub(super) type RequestIndex = Arc<Mutex<HashMap<RequestId, Known>>>;

/// The replies a child's Live Session settled, by request id, shared with its coordinator for the
/// child's whole life: a retry through the root is answered even after the child's loop has moved
/// on, because the child wrote the reply here as it settled it.
pub type SharedReplies = Arc<Mutex<HashMap<RequestId, Reply>>>;

/// Records `reply` as the final one for `id` and returns the retries that were waiting for it.
fn settle(requests: &RequestIndex, id: RequestId, reply: Reply) -> Vec<ReplySender> {
    match lock(requests).insert(id, Known::Settled(reply)) {
        Some(Known::Pending(waiting)) => waiting,
        _ => Vec::new(),
    }
}

/// A request whose effect is still being assembled from the loop's commits for one command.
pub(super) struct OpenRequest {
    id: RequestId,
    reply: ReplySender,
    /// The Session before the first commit that carried events, for a `Created` line.
    pub(super) before: Option<Session>,
    pub(super) events: Vec<SessionEvent>,
    /// What the request's submission became, or what its Cancel restored, carried by an
    /// `Accepted` reply.
    outcome: Option<Outcome>,
}

/// An open request put aside while the loop answers another command, restored by
/// `resume_request`.
pub struct SuspendedRequest(Option<OpenRequest>);

/// Sends a settled request's reply to the request and to the retries that waited for it.
type Delivery = Box<dyn FnOnce() + Send>;

impl LiveSession {
    /// Shares this Live Session's settled request replies with a child's coordinator, so a retry
    /// through the root is answered for the child's whole life. Set once, before the loop settles
    /// anything.
    pub fn share_replies(&mut self, replies: SharedReplies) {
        self.shared_replies = Some(replies);
    }

    /// The final reply a request id was given, if this Live Session has settled it. Read-only:
    /// used to answer a command drained after the loop stopped serving.
    pub fn settled_reply(&self, request_id: RequestId) -> Option<Reply> {
        match lock(&self.requests).get(&request_id) {
            Some(Known::Settled(reply)) => Some(reply.clone()),
            _ => None,
        }
    }

    /// Forgets which lines the settled requests wrote, once their log is deleted: the next log
    /// numbers its lines from the start again. The replies stay, so a retry still never acts twice.
    pub(super) fn retire_log_replies(&self) {
        for known in lock(&self.requests).values_mut() {
            if let Known::Settled(Reply::Accepted { seqs, .. }) = known {
                *seqs = RangeInclusive::new(1, 0);
            }
        }
    }

    /// Starts a request. A known id is answered from the index (a retry of a suspended
    /// request waits for the same reply), and `false` says the Session
    /// is not to be touched. A new id opens a scope: every commit until `finish_request` is
    /// held and written as one batch carrying the id, with the one reply sent once the writer
    /// has it appended. Opening a request finishes the one before it.
    pub fn begin_request(&mut self, request_id: RequestId, reply: ReplySender) -> bool {
        self.finish_request();
        match lock(&self.requests).get_mut(&request_id) {
            Some(Known::Settled(known)) => {
                reply.send(known.clone());
                return false;
            }
            Some(Known::Pending(waiting)) => {
                waiting.push(reply);
                return false;
            }
            None => {}
        }
        self.open_request = Some(OpenRequest {
            id: request_id,
            reply,
            before: None,
            events: Vec::new(),
            outcome: None,
        });
        true
    }

    /// Writes that the user stopped the work, at once and outside the open request's held batch,
    /// so that it reaches the log before anything is ended. Only for this field. The held events
    /// are written after it, so the log replays to this Session only while none of them lifts a
    /// stop: no request may queue a message, send one or a result, and then stop.
    pub fn commit_stop(&mut self) -> Result<(), LogError> {
        let mut draft = self.draft();
        draft
            .apply([SessionEvent::SessionSet(SessionField::Continuation(
                Continuation::Stopped,
            ))])
            .expect("a stop folds into any Session");
        let (after, events, deltas) = draft.into_parts();
        let before = std::mem::replace(&mut self.session, after);
        // A log this opens starts from the Session as it was before the held events.
        let held = self
            .open_request
            .as_ref()
            .and_then(|open| open.before.clone());
        let written = self.write(held.as_ref().unwrap_or(&before), None, events, deltas);
        self.sync_feed_if_changed(&before);
        written.map(drop)
    }

    /// Records that the open request changed nothing, so its reply is `Rejected`. Without a
    /// request there is nobody to tell, and nothing is logged.
    pub fn record_rejection(&mut self, reason: impl Into<Rejection>) {
        if self.open_request.is_some() {
            let reason = reason.into();
            self.change(|draft| draft.apply([SessionEvent::Rejected { reason }]))
                .expect("a rejection folds into any Session");
        }
    }

    /// Records what the open request's submission became, or what its Cancel restored, for its reply. Without a request there
    /// is nobody to tell.
    pub fn record_outcome(&mut self, outcome: Outcome) {
        if let Some(open) = &mut self.open_request {
            open.outcome = Some(outcome);
        }
    }

    /// Puts the open request aside, so what is handled next is not part of it: its commits and
    /// rejections go to their own request, or are written as they come. Its id is indexed as
    /// `Pending`, so a retry meanwhile waits for the original's reply and does not act.
    pub fn suspend_request(&mut self) -> SuspendedRequest {
        // A held request's events are not yet written: a nested command writing directly would
        // land in the log ahead of them and reorder the log relative to memory.
        debug_assert!(
            self.open_request
                .as_ref()
                .is_none_or(|o| o.before.is_none()),
            "a request holding events was suspended"
        );
        let open = self.open_request.take();
        if let Some(open) = &open {
            lock(&self.requests)
                .entry(open.id)
                .or_insert_with(|| Known::Pending(Vec::new()));
        }
        SuspendedRequest(open)
    }

    /// Reopens a suspended request. Any request opened since must be finished.
    pub fn resume_request(&mut self, suspended: SuspendedRequest) {
        debug_assert!(
            self.open_request.is_none(),
            "a request is open over the one being resumed"
        );
        self.open_request = suspended.0;
    }

    /// Writes the open request's held events as one batch with its id and sends the reply once
    /// the writer has it, not after it syncs: a later write or sync failure is the Session's live
    /// error. A write error replies `Failed`, unless the request was refused. Does nothing with
    /// no open request.
    pub fn finish_request(&mut self) {
        if let Some(delivery) = self.settle_request() {
            delivery();
        }
    }

    /// Settles the open request as `Failed` without writing anything, and indexes the reply so a
    /// retry gets it. A request already settled, or none, is left alone.
    pub fn fail_request(&mut self, message: impl Into<String>) {
        if let Some(delivery) = self.settle_request_failed(message) {
            delivery();
        }
    }

    /// Takes the open request and answers it `Failed`; the caller runs the delivery.
    fn settle_request_failed(&mut self, message: impl Into<String>) -> Option<Delivery> {
        let open = self.open_request.take()?;
        let reply = Reply::Failed {
            message: message.into(),
        };
        let waiting = settle(&self.requests, open.id, reply.clone());
        self.record_shared(open.id, &reply);
        Some(Box::new(move || {
            for waiting in waiting {
                waiting.send(reply.clone());
            }
            open.reply.send(reply);
        }))
    }

    /// Mirrors a settled reply into the index a child shares with its coordinator, so a retry
    /// through the root is answered for the child's whole life. A root has no shared index.
    fn record_shared(&self, id: RequestId, reply: &Reply) {
        if let Some(shared) = &self.shared_replies {
            lock(shared).insert(id, reply.clone());
        }
    }

    /// Writes the open request and settles its id in the index. The delivery sends the reply to
    /// the request and to the retries that waited for it; the caller runs it, after anything
    /// that must come first.
    pub(super) fn settle_request(&mut self) -> Option<Delivery> {
        let mut open = self.open_request.take()?;
        let rejection = open.events.iter().find_map(|event| match event {
            SessionEvent::Rejected { reason } => Some(reason.clone()),
            _ => None,
        });
        let written = match open.before {
            Some(before) => self.write(&before, Some(open.id), open.events, Vec::new()),
            None => Ok(Written {
                own: RangeInclusive::new(1, 0),
                created: false,
                lines: Vec::new(),
            }),
        };
        let reply = match (written, rejection) {
            (Err(error), rejection) => {
                self.report_write_failure(&error);
                match rejection {
                    Some(reason) => Reply::Rejected { reason },
                    None => Reply::Failed {
                        message: error.to_string(),
                    },
                }
            }
            (Ok(_), Some(reason)) => Reply::Rejected { reason },
            (Ok(written), None) => Reply::Accepted {
                seqs: written.own,
                outcome: open.outcome.take(),
            },
        };
        let waiting = settle(&self.requests, open.id, reply.clone());
        self.record_shared(open.id, &reply);
        Some(Box::new(move || {
            for waiting in waiting {
                waiting.send(reply.clone());
            }
            open.reply.send(reply);
        }))
    }
}
