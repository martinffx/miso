//! The Window beside a Daemon that holds the whole Session.

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use chrono::Utc;
use miso_core::identity::Same;
use miso_core::session_cache::TTL;
use miso_core::session_log::SessionUpdate;
use miso_core::types::event::{LiveDelta, SessionEvent};
use miso_core::types::{
    AssistantTurn, Item, ResponseItem, Turn, TurnHeader, TurnId, TurnStatus, Turns, UserTurn,
    UserTurnStatus,
};
use uuid::Uuid;

use super::Window;
use crate::follow::assemble_tests::Daemon;
use crate::protocol::{MAX_LINE_BYTES, TurnRange, TurnsReply};

fn n(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn reply(daemon: &Daemon, range: TurnRange) -> TurnsReply {
    TurnsReply::of(
        Uuid::new_v4(),
        daemon.seq,
        &daemon.session,
        range,
        MAX_LINE_BYTES,
    )
    .unwrap()
}

/// A Window that has the last `held` turns of `daemon`.
fn window(daemon: &Daemon, held: usize, now: Instant) -> Window {
    Window::new(reply(daemon, TurnRange::Last { n: n(held) }), now)
}

fn load(window: &mut Window, daemon: &Daemon, range: TurnRange, now: Instant) {
    assert!(window.loaded(range, reply(daemon, range), now), "{range:?}");
}

fn apply(window: &mut Window, update: &SessionUpdate, now: Instant) -> bool {
    window.apply(update, now).unwrap()
}

fn ids(turns: &Turns) -> Vec<TurnId> {
    turns.iter().map(|turn| turn.id()).collect()
}

fn json(turn: &Turn) -> serde_json::Value {
    serde_json::to_value(turn).unwrap()
}

/// Every held turn is the Daemon's, in its order, and any turn of the Daemon's between two held
/// ones, or beyond them, is behind a marked gap.
fn check(window: &Window, daemon: &Daemon, context: &str) {
    let theirs = daemon.session.turns();
    let mut next = 0;
    for turn in window.turns() {
        let at = theirs
            .iter()
            .position(|known| known.id() == turn.id())
            .unwrap_or_else(|| panic!("{context}: the Daemon has no turn {}", turn.id()));
        assert!(at >= next, "{context}: out of order or held twice");
        assert_eq!(json(turn), json(&theirs[at]), "{context}: turn {at}");
        assert!(
            at == next || window.gap_before(turn.id()),
            "{context}: unmarked hole before turn {at}"
        );
        next = at + 1;
    }
    assert!(
        next == theirs.len() || window.gap_at_end(),
        "{context}: unmarked hole at the end"
    );
}

/// A new Assistant Turn with one reply, after the turn at `after`, as the Daemon logs it.
fn add(daemon: &mut Daemon, after: Option<usize>, text: &str) -> Vec<SessionUpdate> {
    let turn = Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now(),
        Vec::new(),
    ));
    let turn_id = turn.id();
    let after = after.map(|at| daemon.id(at));
    vec![
        daemon.commit(SessionEvent::TurnUpserted {
            turn: TurnHeader::from(&turn),
            after,
        }),
        daemon.commit(SessionEvent::ItemUpserted {
            turn_id,
            after: None,
            item: Box::new(Item::Response(ResponseItem::for_test(text))),
        }),
    ]
}

/// A prompt that is done, appended: it ends the Current Run before it.
fn prompt(daemon: &mut Daemon) -> SessionUpdate {
    let turn = UserTurn::for_test(Uuid::new_v4(), Utc::now(), &["hi"], UserTurnStatus::Done);
    let after = daemon.session.turns().back().map(|turn| turn.id());
    daemon.commit(SessionEvent::TurnUpserted {
        turn: TurnHeader::from(&turn),
        after,
    })
}

/// A xorshift generator, so a failing run is the same every time.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound.max(1) as u64) as usize
    }
}

/// A streaming Assistant Turn of the Daemon: started, then one chunk of text.
fn stream(daemon: &mut Daemon) -> Vec<SessionUpdate> {
    let deltas = [
        LiveDelta::AssistantTurnStarted {
            turn_id: Uuid::new_v4(),
            started_at: Utc::now(),
        },
        LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: "streaming".into(),
        },
    ];
    deltas
        .into_iter()
        .map(|delta| {
            daemon.session = daemon.session.stream(&delta).unwrap();
            SessionUpdate::Delta {
                after_seq: daemon.seq,
                delta,
            }
        })
        .collect()
}

/// The streaming turn is finished: its header is logged, then its reply.
fn finish(daemon: &mut Daemon) -> Vec<SessionUpdate> {
    let at = daemon.session.turns().len() - 1;
    let Turn::Assistant(assistant) = &*daemon.session.turns()[at] else {
        panic!("an assistant turn");
    };
    let done = AssistantTurn::for_test(TurnStatus::Finalized, Utc::now(), Vec::new());
    let mut header = serde_json::to_value(TurnHeader::from(assistant)).unwrap();
    header["Assistant"]["status"] =
        serde_json::to_value(TurnHeader::from(&done)).unwrap()["Assistant"]["status"].clone();
    let item = assistant.items().iter().next().map(|item| (**item).clone());
    let turn_id = daemon.id(at);
    let after = at.checked_sub(1).map(|at| daemon.id(at));
    let mut updates = vec![daemon.commit(SessionEvent::TurnUpserted {
        turn: serde_json::from_value(header).unwrap(),
        after,
    })];
    updates.extend(item.map(|item| {
        daemon.commit(SessionEvent::ItemUpserted {
            turn_id,
            after: None,
            item: Box::new(item),
        })
    }));
    updates
}

#[test]
fn updates_before_during_and_after_requests_leave_the_turns_the_daemon_has() {
    for seed in 1..=300 {
        let mut random = Random(seed);
        let mut daemon = Daemon::new(12);
        let mut now = Instant::now();
        let mut window = window(&daemon, 3, now);
        let mut streaming = false;
        // The range asked for and not answered yet.
        let mut asked: Option<TurnRange> = None;
        for step in 0..60 {
            let context = format!("seed {seed}, step {step}");
            // A streaming turn stays last and is changed only by finishing it.
            let settled = daemon.session.turns().len() - usize::from(streaming);
            let mut updates = Vec::new();
            match random.below(10) {
                0 if settled > 0 => {
                    let at = random.below(settled);
                    if daemon.session.turns()[at].as_assistant().is_some() {
                        updates.push(daemon.change(at, &format!("step {step}")));
                    }
                }
                8 if !streaming => updates.push(prompt(&mut daemon)),
                1 if settled > 0 => updates.push(daemon.remove(random.below(settled))),
                2 if !streaming => {
                    let after = settled.checked_sub(1);
                    updates.extend(add(&mut daemon, after, &format!("new {step}")));
                }
                3 if !streaming && settled > 0 => {
                    let after = Some(random.below(settled));
                    updates.extend(add(&mut daemon, after, &format!("inserted {step}")));
                }
                4 => {
                    updates = if streaming {
                        finish(&mut daemon)
                    } else {
                        stream(&mut daemon)
                    };
                    streaming = !streaming;
                }
                5 | 6 => match asked.take() {
                    // The reply, which includes every update sent before it.
                    Some(range) => {
                        let len = daemon.session.turns().len();
                        let gone = matches!(range,
                            TurnRange::Before { turn, .. } | TurnRange::After { turn, .. }
                            | TurnRange::Around { turn, .. }
                                if !daemon.session.turns().iter().any(|t| t.id() == turn));
                        if !gone && len > 0 {
                            window.loaded(range, reply(&daemon, range), now);
                        }
                    }
                    None => {
                        let count = n(1 + random.below(4));
                        let held = ids(window.turns());
                        let any = held.get(random.below(held.len())).copied();
                        let all = ids(daemon.session.turns());
                        let jump = all.get(random.below(all.len())).copied();
                        asked = window.missing().or(match (random.below(5), any, jump) {
                            (0, Some(turn), _) => Some(TurnRange::Before { n: count, turn }),
                            (1, Some(turn), _) => Some(TurnRange::After { n: count, turn }),
                            (2, _, Some(turn)) => Some(TurnRange::Around { n: count, turn }),
                            (3, _, _) => Some(TurnRange::First { n: count }),
                            _ => Some(TurnRange::Last { n: count }),
                        });
                    }
                },
                7 => {
                    now += TTL / 2;
                    let live: Vec<TurnId> = ids(window.turns()).split_off(window.live_end_start());
                    let dropped = window.drop_unused(now);
                    assert!(live.iter().all(|id| !dropped.contains(id)), "{context}");
                }
                _ => {
                    let held = ids(window.turns());
                    window.used(held.get(random.below(held.len())).copied(), now);
                }
            }
            for update in &updates {
                window.apply(update, now).expect(&context);
            }
            check(&window, &daemon, &context);
        }
    }
}

#[test]
fn an_update_to_a_turn_that_is_not_loaded_changes_nothing() {
    let mut daemon = Daemon::new(8);
    let now = Instant::now();
    let mut window = window(&daemon, 2, now);
    let before = window.clone();

    // A change, a removal, an insertion and a change of a header, all among the turns not held.
    let header = TurnHeader::from(&*daemon.session.turns()[2]);
    let mut updates = vec![daemon.change(1, "changed"), daemon.remove(4)];
    updates.extend(add(&mut daemon, Some(2), "inserted"));
    updates.push(daemon.commit(SessionEvent::TurnUpserted {
        turn: header,
        after: Some(daemon.id(1)),
    }));
    for update in &updates {
        assert!(!apply(&mut window, update, now), "{update:?}");
    }

    assert!(window.same(&before));
    check(&window, &daemon, "after");
}

#[test]
fn the_live_end_is_never_dropped() {
    let mut daemon = Daemon::new(5);
    prompt(&mut daemon);
    stream(&mut daemon);
    let now = Instant::now();
    let mut window = window(&daemon, 4, now);
    // Two older turns, then the prompt and the answer that is streaming.
    let held = ids(window.turns());
    assert_eq!(window.live_end_start(), 2);

    assert_eq!(window.drop_unused(now + TTL * 3), held[..2]);
    assert_eq!(ids(window.turns()), held[2..]);
    assert_eq!(window.next_drop(), None);

    // Once the answer is finished the prompt leaves the live end, and its time starts.
    let later = now + TTL * 4;
    for update in &finish(&mut daemon) {
        apply(&mut window, update, later);
    }
    assert_eq!(window.next_drop(), Some(later + TTL));
    window.used([held[2]], later + Duration::from_secs(30));
    assert!(window.drop_unused(later + TTL).is_empty());
    assert_eq!(window.drop_unused(later + TTL * 2), held[2..3]);
    assert!(window.drop_unused(later + TTL * 10).is_empty());
    assert_eq!(ids(window.turns()), held[3..]);
    check(&window, &daemon, "after the drops");
}

#[test]
fn a_turn_removed_while_its_neighbours_load_leaves_no_gap_or_duplicate() {
    let now = Instant::now();
    // Turns 0..3 are held, 3..6 are not, 6..9 are the last ones.
    let holed = |daemon: &Daemon| {
        let mut window = window(daemon, 3, now);
        load(&mut window, daemon, TurnRange::First { n: n(3) }, now);
        assert!(window.gap_before(daemon.id(6)));
        window
    };
    for removed in [2, 3, 5, 6] {
        for reply_first in [false, true] {
            let mut daemon = Daemon::new(9);
            let mut window = holed(&daemon);
            let range = TurnRange::After {
                n: n(3),
                turn: daemon.id(1),
            };
            let early = reply_first.then(|| reply(&daemon, range));
            if let Some(early) = early {
                assert!(window.loaded(range, early, now));
            }
            let update = daemon.remove(removed);
            apply(&mut window, &update, now);
            check(&window, &daemon, "removed");
            // What closes the gap is asked for until it is closed.
            while let Some(at) = ids(window.turns())
                .iter()
                .position(|id| window.gap_before(*id))
            {
                let turn = window.turns()[at - 1].id();
                load(
                    &mut window,
                    &daemon,
                    TurnRange::After { n: n(2), turn },
                    now,
                );
                check(&window, &daemon, &format!("turn {removed} removed"));
            }
            assert_eq!(ids(window.turns()), ids(daemon.session.turns()));
        }
    }
}

#[test]
fn the_end_is_marked_missing_when_the_last_held_turn_goes() {
    let mut daemon = Daemon::new(4);
    let now = Instant::now();
    let mut window = window(&daemon, 1, now);

    let update = daemon.remove(3);
    apply(&mut window, &update, now);

    assert!(window.gap_at_end());
    let range = window.missing().expect("the end is asked for");
    load(&mut window, &daemon, range, now);
    assert!(!window.gap_at_end());
    check(&window, &daemon, "reloaded");
}
