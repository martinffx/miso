//! Putting a complete Session together from `turns` replies.
//!
//! The Daemon puts a reply after every update it has and before any later one, so when a reply
//! arrives, the Client has been sent exactly the updates the reply includes. The rule:
//!
//! 1. The last turns are asked for first. Updates before that reply are dropped: it includes them.
//! 2. From then on, each update is applied to the turns held (`Session::fold_part` and
//!    `stream_part`). A change to a turn that is not held is dropped, for the reply that brings the
//!    turn includes it. One exception: a new turn that follows one not held still goes behind a
//!    first held turn that is not logged yet, as the Daemon's fold puts it there.
//! 3. The turns before the oldest of the latest reply are asked for next. A reply's turns go in
//!    front of those held, and a held turn that the reply has too is the reply's. Nothing is
//!    replayed onto them.
//! 4. Only turns are kept between replies. The Session's state is the one of the reply that has no
//!    turns before it, which is exact, and what state derives from all turns needs no fold here.
//! 5. A turn asked before that is gone (`UnknownTurn`), or a Session that does not validate once
//!    whole, starts this Session again from 1. A lag or a close is the root's, which the Client
//!    answers by attaching again.
//!
//! Until it is whole, the Session is shown to no one and judged by nothing.

use std::num::NonZeroUsize;

use miso_core::protocol::RequestId;
use miso_core::replica::NeedsAttach;
use miso_core::session_log::{Seq, SessionUpdate};
use miso_core::types::{LiveChange, PageTurn, Session, TurnId};
use uuid::Uuid;

use super::Gap;
use crate::protocol::{
    ClientCall, ClientMessage, RpcError, ServerError, Snapshot, TurnRange, TurnsParams, TurnsReply,
    Unfollowable, Update,
};

/// One Session being put together, the root's or a Subagent's.
pub struct Pages {
    session_id: Uuid,
    /// The `turns` call that is out.
    asked: RequestId,
    /// The turns so far and the last line folded into them; none before the first reply.
    held: Option<Box<(Session, Seq)>>,
}

/// What a reply led to.
pub enum Paged {
    /// More is to be sent for.
    Ask(ClientMessage),
    /// The whole Session, as the Snapshot of the last reply.
    Whole(Box<Snapshot>),
}

impl Pages {
    /// Starts on Session `session_id`, with the call to send.
    pub fn of(session_id: Uuid) -> (Self, ClientMessage) {
        let mut pages = Self {
            session_id,
            asked: RequestId::nil(),
            held: None,
        };
        let call = pages.start();
        (pages, call)
    }

    /// The id of the call that is out.
    pub fn asked(&self) -> RequestId {
        self.asked
    }

    fn start(&mut self) -> ClientMessage {
        self.held = None;
        self.ask(TurnRange::Last {
            n: NonZeroUsize::MAX,
        })
    }

    /// The Daemon gives as many as it will.
    fn ask(&mut self, range: TurnRange) -> ClientMessage {
        self.asked = RequestId::new_v4();
        ClientMessage {
            id: self.asked,
            call: ClientCall::Turns(TurnsParams {
                session_id: self.session_id,
                range,
            }),
        }
    }

    /// An update of this Session's feed.
    pub fn apply(&mut self, update: &SessionUpdate) -> Result<(), NeedsAttach> {
        let Some((held, seq)) = self.held.as_deref_mut() else {
            return Ok(());
        };
        match update {
            SessionUpdate::Committed(lines) => {
                for line in lines {
                    if line.seq > *seq {
                        *held = held.fold_part(&line.event)?;
                        *seq = line.seq;
                    }
                }
            }
            SessionUpdate::Delta { delta, .. } => *held = held.stream_part(delta)?,
            SessionUpdate::Live { .. } => {}
        }
        Ok(())
    }

    /// The answer to the call that is out.
    pub fn answered(&mut self, reply: TurnsReply) -> Paged {
        let TurnsReply {
            turns,
            more_before,
            more_after: _,
            mut state,
        } = reply;
        let page: Vec<PageTurn> = turns.into_iter().map(PageTurn::from).collect();
        let oldest: Option<TurnId> = page.first().map(PageTurn::id);
        let held = self.held.take();
        let session = std::mem::take(&mut state.session).with_page(
            page,
            held.as_deref().map(|(session, _)| session),
            0,
        );
        if more_before && let Some(turn) = oldest {
            self.held = Some(Box::new((session, state.seq)));
            return Paged::Ask(self.ask(TurnRange::Before {
                n: NonZeroUsize::MAX,
                turn,
            }));
        }
        if let Err(error) = session.validate_folded() {
            tracing::warn!(%error, "the assembled Session is not valid; asking again");
            return Paged::Ask(self.start());
        }
        state.session = session;
        Paged::Whole(state)
    }

    /// The Daemon refused the call that is out: the call to send when that only means the turns
    /// moved.
    pub fn refused(&mut self, error: &RpcError) -> Option<ClientMessage> {
        (self.held.is_some() && matches!(error, RpcError::Server(ServerError::UnknownTurn { .. })))
            .then(|| self.start())
    }
}

/// The root being put together after an `attach`, which lists its Subagents but holds no turns.
pub struct Assembly {
    attached: Box<Snapshot>,
    pages: Pages,
    /// What is not the root's turns: the Subagents' updates and the root's news of them, for the
    /// Client to apply once it follows the whole Session.
    later: Vec<(Uuid, Update)>,
}

/// What a reply led to.
pub enum Assembling {
    Ask(ClientMessage),
    Done {
        snapshot: Box<Snapshot>,
        later: Vec<(Uuid, Update)>,
    },
}

impl Assembly {
    /// Starts on the root `attached` is of, with the call to send.
    pub fn new(attached: Box<Snapshot>) -> (Self, ClientMessage) {
        let (pages, call) = Pages::of(attached.session.id());
        let assembly = Self {
            attached,
            pages,
            later: Vec::new(),
        };
        (assembly, call)
    }

    pub fn root(&self) -> Uuid {
        self.attached.session.id()
    }

    /// The id of the call that is out.
    pub fn asked(&self) -> RequestId {
        self.pages.asked
    }

    /// An update of the feed of Session `session_id`.
    pub fn apply(&mut self, session_id: Uuid, update: Update) -> Result<(), Gap> {
        if session_id != self.root() {
            self.later.push((session_id, update));
            return Ok(());
        }
        let update =
            SessionUpdate::try_from(update).map_err(|unfollowable| match unfollowable {
                Unfollowable::Closed => Gap::Closed,
                Unfollowable::Lagged => Gap::Lagged,
            })?;
        self.pages.apply(&update)?;
        if let SessionUpdate::Live {
            change: LiveChange::ChildStarted { .. } | LiveChange::ChildEnded { .. },
            ..
        } = &update
        {
            self.later.push((session_id, update.into()));
        }
        Ok(())
    }

    /// The answer to call `id`; `None` when it is not the one that is out.
    pub fn answered(&mut self, id: RequestId, reply: TurnsReply) -> Option<Assembling> {
        if id != self.pages.asked {
            return None;
        }
        Some(match self.pages.answered(reply) {
            Paged::Ask(call) => Assembling::Ask(call),
            Paged::Whole(mut snapshot) => {
                snapshot.subagents = std::mem::take(&mut self.attached.subagents);
                snapshot.sandbox = self.attached.sandbox.take();
                Assembling::Done {
                    snapshot,
                    later: std::mem::take(&mut self.later),
                }
            }
        })
    }

    /// As `Pages::refused`, for the call that is out.
    pub fn refused(&mut self, error: &RpcError) -> Option<ClientMessage> {
        self.pages.refused(error)
    }
}
