//! Replies read at different log positions, with the updates between them.

use std::num::NonZeroUsize;

use chrono::Utc;
use miso_core::session_log::{LogLine, Seq, SessionUpdate};
use miso_core::types::event::SessionEvent;
use miso_core::types::{AssistantTurn, Item, ResponseItem, Session, Turn, TurnId, TurnStatus};

use super::{Paged, Pages};
use crate::protocol::{ClientCall, ClientMessage, MAX_LINE_BYTES, RpcError, TurnRange, TurnsReply};

/// The Daemon's Session and its last line.
pub(crate) struct Daemon {
    pub(crate) session: Session,
    pub(crate) seq: Seq,
}

impl Daemon {
    pub(crate) fn new(turns: usize) -> Self {
        let turns = (0..turns)
            .map(|n| {
                let item = Item::Response(ResponseItem::for_test(&format!("turn {n}")));
                Turn::Assistant(AssistantTurn::for_test(
                    TurnStatus::Finalized,
                    Utc::now(),
                    vec![item],
                ))
            })
            .collect();
        Self {
            session: Session::with_turns_for_test(turns),
            seq: 10,
        }
    }

    /// Answers `call` with no more than `n` turns, as a Daemon may.
    fn answer(&self, call: &ClientMessage, n: usize) -> Result<TurnsReply, RpcError> {
        let ClientCall::Turns(params) = &call.call else {
            panic!("a `turns` call");
        };
        let n = NonZeroUsize::new(n).unwrap();
        let range = match params.range {
            TurnRange::Last { .. } => TurnRange::Last { n },
            TurnRange::Before { turn, .. } => TurnRange::Before { n, turn },
            other => panic!("not asked for: {other:?}"),
        };
        TurnsReply::of(call.id, self.seq, &self.session, range, MAX_LINE_BYTES)
    }

    /// Commits `event`, and what the Client is sent of it.
    pub(crate) fn commit(&mut self, event: SessionEvent) -> SessionUpdate {
        self.session = self.session.fold(&event).unwrap();
        self.seq += 1;
        SessionUpdate::Committed(vec![LogLine {
            seq: self.seq,
            at: Utc::now(),
            request_id: None,
            event,
            end: true,
        }])
    }

    pub(crate) fn id(&self, turn: usize) -> TurnId {
        self.session.turns()[turn].id()
    }

    /// Rewrites the text of turn `turn`.
    pub(crate) fn change(&mut self, turn: usize, text: &str) -> SessionUpdate {
        let turn_id = self.id(turn);
        let Turn::Assistant(assistant) = &*self.session.turns()[turn] else {
            panic!("an assistant turn");
        };
        let item = assistant.items().iter().next().expect("a response");
        let mut item = serde_json::to_value(item).unwrap();
        item["Response"]["text"] = text.into();
        let item: Item = serde_json::from_value(item).unwrap();
        self.commit(SessionEvent::ItemUpserted {
            turn_id,
            after: None,
            item: Box::new(item),
        })
    }

    pub(crate) fn remove(&mut self, turn: usize) -> SessionUpdate {
        let turn_id = self.id(turn);
        self.commit(SessionEvent::TurnRemoved { turn_id })
    }
}

fn turns_of(session: &Session) -> serde_json::Value {
    serde_json::to_value(session.turns()).unwrap()
}

#[test]
fn a_turn_changed_or_removed_between_two_replies_ends_up_as_the_daemon_has_it() {
    let mut daemon = Daemon::new(6);
    let (mut pages, call) = Pages::of(daemon.session.id());
    let Paged::Ask(call) = pages.answered(daemon.answer(&call, 3).unwrap()) else {
        panic!("more turns are to come");
    };

    // Of the turns held, and of those not here yet.
    for update in [
        daemon.change(4, "held, changed"),
        daemon.remove(5),
        daemon.change(1, "not held, changed"),
        daemon.remove(2),
    ] {
        pages.apply(&update).unwrap();
    }

    let Paged::Whole(whole) = pages.answered(daemon.answer(&call, 100).unwrap()) else {
        panic!("nothing is left");
    };
    assert_eq!(turns_of(&whole.session), turns_of(&daemon.session));
}

#[test]
fn the_removal_of_the_turn_a_page_was_asked_before_starts_again() {
    let mut daemon = Daemon::new(4);
    let (mut pages, call) = Pages::of(daemon.session.id());
    let Paged::Ask(call) = pages.answered(daemon.answer(&call, 2).unwrap()) else {
        panic!("more turns are to come");
    };

    let removed = daemon.remove(2);
    pages.apply(&removed).unwrap();
    let error = daemon.answer(&call, 2).expect_err("the turn is gone");
    let again = pages.refused(&error).expect("it starts again");

    let Paged::Whole(whole) = pages.answered(daemon.answer(&again, 100).unwrap()) else {
        panic!("nothing is left");
    };
    assert_eq!(turns_of(&whole.session), turns_of(&daemon.session));
}
