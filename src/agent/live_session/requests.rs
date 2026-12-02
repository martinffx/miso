//! The request scope of a Live Session: a `Command::Request`'s commits are held and written as one
//! batch carrying its id, then the one reply is sent and indexed so a retry gets it again.

use super::{LiveSession, Written, lock};
use crate::agent::protocol::{Outcome, Reply, ReplySender};
use crate::agent::types::Session;
use crate::agent::types::event::{Rejection, SessionEvent};
use crate::session_store::log::RequestId;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

/// What the index knows of a request.
pub(super) enum Known {
    /// Suspended, or settled with its batch queued behind a barrier that has not been acked: a
    /// retry waits here and gets the same final reply as the original.
    Pending(Vec<ReplySender>),
    Settled(Reply),
}

/// What each request was answered, shared with the sends that run off the runtime's threads.
pub(super) type RequestIndex = Arc<Mutex<HashMap<RequestId, Known>>>;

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
    /// What the request's submission became, carried by an `Accepted` reply.
    outcome: Option<Outcome>,
}

/// An open request put aside while the loop answers another command, restored by
/// `resume_request`.
pub(crate) struct SuspendedRequest(Option<OpenRequest>);

/// Sends a settled request's reply once the writer has its batch. Blocks: run it off the
/// runtime's threads.
type Delivery = Box<dyn FnOnce() + Send>;

impl LiveSession {
    /// The final reply a request id was given, if this Live Session has settled it.
    #[cfg(test)]
    pub(crate) fn reply_for(&self, request_id: RequestId) -> Option<Reply> {
        match lock(&self.requests).get(&request_id) {
            Some(Known::Settled(reply)) => Some(reply.clone()),
            _ => None,
        }
    }

    /// Whether this Live Session has seen the request id, settled, suspended or awaiting its ack.
    pub(crate) fn knows_request(&self, request_id: RequestId) -> bool {
        lock(&self.requests).contains_key(&request_id)
    }

    /// Starts a request. A known id is answered from the index (a retry of a request still
    /// awaiting its ack, or suspended, waits for the same reply), and `false` says the Session
    /// is not to be touched. A new id opens a scope: every commit until `finish_request` is
    /// held and written as one batch carrying the id, with the one reply sent once the writer
    /// has it. Opening a request finishes the one before it.
    pub(crate) fn begin_request(&mut self, request_id: RequestId, reply: ReplySender) -> bool {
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

    /// Records that the open request changed nothing, so its reply is `Rejected`. Without a
    /// request there is nobody to tell, and nothing is logged.
    pub(crate) fn record_rejection(&mut self, reason: impl Into<Rejection>) {
        if self.open_request.is_some() {
            let reason = reason.into();
            self.change(|draft| draft.apply([SessionEvent::Rejected { reason }]))
                .expect("a rejection folds into any Session");
        }
    }

    /// Records what the open request's submission became, for its reply. Without a request there
    /// is nobody to tell.
    pub(crate) fn record_outcome(&mut self, outcome: Outcome) {
        if let Some(open) = &mut self.open_request {
            open.outcome = Some(outcome);
        }
    }

    /// Puts the open request aside, so what is handled next is not part of it: its commits and
    /// rejections go to their own request, or are written as they come. Its id is indexed as
    /// `Pending`, so a retry meanwhile waits for the original's reply and does not act.
    pub(crate) fn suspend_request(&mut self) -> SuspendedRequest {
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
    pub(crate) fn resume_request(&mut self, suspended: SuspendedRequest) {
        debug_assert!(
            self.open_request.is_none(),
            "a request is open over the one being resumed"
        );
        self.open_request = suspended.0;
    }

    /// Writes the open request's held events as one batch with its id, queues the barrier behind
    /// it, and sends the reply once the writer acks (off the runtime's threads), or at once when
    /// nothing was written. A write error replies `Failed`. Does nothing with no open request.
    pub(crate) fn finish_request(&mut self) {
        let Some(delivery) = self.settle_request() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(delivery)),
            Err(_) => delivery(),
        }
    }

    /// Writes the open request and queues its barrier. The index keeps the id `Pending` until
    /// the delivery, which waits for the ack, writes the final reply; the caller runs the
    /// delivery before it shuts the writer down.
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
                #[cfg(feature = "daemon")]
                created: false,
                #[cfg(feature = "daemon")]
                lines: Vec::new(),
            }),
        };
        let wrote = written
            .as_ref()
            .is_ok_and(|written| !written.own.is_empty());
        let reply = match (written, rejection) {
            (Err(error), _) => {
                self.report_write_failure(&error);
                Reply::Failed {
                    message: error.to_string(),
                }
            }
            (Ok(_), Some(reason)) => Reply::Rejected { reason },
            (Ok(written), None) => Reply::Accepted {
                seqs: written.own,
                outcome: open.outcome.take(),
            },
        };
        let barrier = if wrote {
            lock(&self.flusher)
                .as_ref()
                .map(|flusher| flusher.begin_flush())
        } else {
            None
        };
        let ack = match barrier {
            Some(Ok(ack)) => ack,
            // Nothing was written, or the writer is already gone: the reply is final.
            other => {
                let reply = match other {
                    Some(Err(error)) => Reply::Failed {
                        message: error.to_string(),
                    },
                    _ => reply,
                };
                let waiting = settle(&self.requests, open.id, reply.clone());
                return Some(Box::new(move || {
                    for waiting in waiting {
                        waiting.send(reply.clone());
                    }
                    open.reply.send(reply);
                }));
            }
        };
        lock(&self.requests)
            .entry(open.id)
            .or_insert_with(|| Known::Pending(Vec::new()));
        let requests = Arc::clone(&self.requests);
        Some(Box::new(move || {
            let reply = match ack.wait() {
                Ok(()) => reply,
                // The index must not say the log has what the writer failed to write.
                Err(error) => Reply::Failed {
                    message: error.to_string(),
                },
            };
            for waiting in settle(&requests, open.id, reply.clone()) {
                waiting.send(reply.clone());
            }
            open.reply.send(reply);
        }))
    }
}
