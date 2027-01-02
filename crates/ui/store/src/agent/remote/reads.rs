//! The `turns` calls made for one use: a page read for a copy or for exit printing, which never
//! joins a Window, and the turns around a place the view is to jump to, which do. A reply to a
//! call given up is not looked at, so a late one moves no view.

use super::*;
use miso_client::{TurnRange, TurnsParams, TurnsReply};
use miso_core::types::PageTurn;

/// How many turns a page read or a jump asks for.
const TURNS: NonZeroUsize = miso_client::OPENING_TURNS;

/// Some turns of a Session in order, read and not kept.
#[derive(Debug)]
pub struct Page {
    pub turns: Excerpt,
    /// Whether the Session has turns after the last of these.
    pub more_after: bool,
}

/// A page, or why there is none.
type Answer = Result<Page, Arc<str>>;

#[derive(Default)]
pub(super) struct Reads {
    /// The page call that is out, with its answer once it came.
    page: Option<(RequestId, Option<Answer>)>,
    jump: Option<(RequestId, Uuid, TurnRange)>,
}

impl Remote {
    /// Asks for the turns of `session` after turn `after`, or its first, in place of any page
    /// asked for before. `None` when the Daemon cannot be asked.
    pub(in crate::agent) fn read_turns(
        &mut self,
        session_id: Uuid,
        after: Option<TurnId>,
    ) -> Option<RequestId> {
        let n = TURNS;
        let range = match after {
            Some(turn) => TurnRange::After { n, turn },
            None => TurnRange::First { n },
        };
        let id = Uuid::new_v4();
        let call = ClientCall::Turns(TurnsParams { session_id, range });
        let sent = self.write_unasked(id, call);
        self.reads.page = sent.then_some((id, None));
        sent.then_some(id)
    }

    /// The page asked for as `id`, or why there is none, once it came.
    pub(in crate::agent) fn take_page(&mut self, id: RequestId) -> Option<Result<Page, Arc<str>>> {
        let (_, answer) = self
            .reads
            .page
            .take_if(|(asked, answer)| *asked == id && answer.is_some())?;
        answer
    }

    pub(in crate::agent) fn cancel_read(&mut self) {
        self.reads.page = None;
    }

    /// Loads the turns around `turn` into the Window of `session`, in place of any jump before.
    pub(in crate::agent) fn load_around(&mut self, session_id: Uuid, turn: TurnId) {
        let range = TurnRange::Around { n: TURNS, turn };
        let jump = &self.reads.jump;
        if jump.is_some_and(|(_, of, asked)| of == session_id && asked == range) {
            return;
        }
        let id = Uuid::new_v4();
        let call = ClientCall::Turns(TurnsParams { session_id, range });
        let sent = self.write_unasked(id, call);
        self.reads.jump = sent.then_some((id, session_id, range));
    }

    pub(in crate::agent) fn cancel_jump(&mut self) {
        self.reads.jump = None;
    }

    /// Whether the turns of a jump are still on the way.
    pub(in crate::agent) fn jumping(&self) -> bool {
        self.reads.jump.is_some()
    }

    /// Takes the reply when it answers a page or a jump, and gives it back when it does not.
    pub(super) fn read_answered(&mut self, id: RequestId, reply: TurnsReply) -> Option<TurnsReply> {
        if let Some((_, answer)) = self.reads.page.as_mut().filter(|(asked, _)| *asked == id) {
            let TurnsReply {
                turns,
                more_after,
                state,
                ..
            } = reply;
            let turns = turns.into_iter().map(PageTurn::from).collect();
            let turns = state.into_session().with_page(turns, None, 0);
            *answer = Some(Ok(Page {
                turns: Excerpt::from(turns),
                more_after,
            }));
            return None;
        }
        let Some((_, session_id, range)) = self.reads.jump.take_if(|jump| jump.0 == id) else {
            return Some(reply);
        };
        if !self.load_into(session_id, range, reply) {
            self.jump_failed("they have no place beside the turns held");
        }
        None
    }

    /// Whether `id` was a page's or a jump's call, which the Daemon refused.
    pub(super) fn read_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        let reason = match error {
            RpcError::Server(ServerError::UnknownTurn { .. }) => "the turn is gone".to_owned(),
            error => error.to_string(),
        };
        if let Some((_, answer)) = self.reads.page.as_mut().filter(|(asked, _)| *asked == id) {
            *answer = Some(Err(reason.into()));
            true
        } else if self.reads.jump.take_if(|jump| jump.0 == id).is_some() {
            self.jump_failed(&reason);
            true
        } else {
            false
        }
    }

    fn jump_failed(&mut self, reason: &str) {
        let message = format!("could not load turns: {reason}");
        self.queue_notice(TurnSummary::Error(message));
    }

    /// No answer is coming for a page or a jump that is out.
    pub(super) fn abandon_reads(&mut self, reason: &str) {
        self.reads.jump = None;
        if let Some((_, answer @ None)) = self.reads.page.as_mut() {
            *answer = Some(Err(reason.into()));
        }
    }
}
