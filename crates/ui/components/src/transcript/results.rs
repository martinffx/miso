//! Find's matches once the Daemon has answered: its list, which covers the whole Session Log,
//! with what the UI has that the log may not have held when it was searched.
//!
//! The answer is not asked for again while the Session goes on. A turn that was settled when the
//! search was asked for, and is still the same, is the Daemon's to count. Any other, such as one
//! that streams or is new, is counted here, the way the Daemon counts, in place of what the
//! answer says of it. So a match is counted once, before and after it is logged.

use super::position::EntryKey;
use miso_core::find::{Found, MAX_MATCHES, Pattern, Query, TurnMatches};
use miso_core::turn::live_end_start;
use miso_core::types::{Excerpt, Turn, TurnId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// One match: its entry, and which of that entry's matches it is.
pub type Hit = (EntryKey, usize);

pub struct Results {
    pattern: Pattern,
    found: Found,
    /// The Session as it was when the search was asked for, and where its live end started.
    asked: HashMap<TurnId, Arc<Turn>>,
    live_end: HashSet<TurnId>,
    /// The matches of each turn counted here, until it changes.
    counted: HashMap<TurnId, (Arc<Turn>, Counted)>,
    /// Newest first, at most as many as the Daemon names.
    hits: Vec<Hit>,
    total: usize,
    /// The current match, and where it was in `hits`.
    current: Option<(Hit, usize)>,
}

/// The matches of one turn, newest first, and how many there are.
struct Counted {
    hits: Vec<Hit>,
    total: usize,
}

impl Counted {
    fn of(turn: &Turn, pattern: &Pattern) -> Self {
        let id = turn.id();
        let entries = TurnMatches::of(turn, pattern).entries();
        let total = entries.iter().map(|(_, count)| count).sum();
        let hits = entries
            .into_iter()
            .rev()
            .flat_map(|(item, count)| {
                let key = EntryKey::Turn { turn: id, item };
                (0..count).rev().map(move |nth| (key, nth))
            })
            .take(MAX_MATCHES)
            .collect();
        Self { hits, total }
    }
}

impl Results {
    /// `found` for `query`, asked for when the Session was `asked`. It lists nothing until
    /// [`Self::merge`].
    pub fn new(query: &Query, found: Found, asked: &Excerpt) -> Self {
        let turns = asked.turns();
        // Of the turns after the last gap, as the Window's live end is: across a gap an old turn
        // would reach over turns loaded later, which the Daemon counts.
        let tail = turns
            .iter()
            .rposition(|turn| asked.gap_before(turn.id()))
            .unwrap_or(0);
        let tail = turns.clone().skip(tail);
        let live_end = tail.iter().skip(live_end_start(&tail));
        Self {
            pattern: Pattern::new(query),
            found,
            live_end: live_end.map(|turn| turn.id()).collect(),
            asked: turns
                .iter()
                .map(|turn| (turn.id(), Arc::clone(turn)))
                .collect(),
            counted: HashMap::new(),
            hits: Vec::new(),
            total: 0,
            current: None,
        }
    }

    /// Lists the matches of the Session as it is `now`. `outside` are those of the entries that
    /// are no turn's, such as the Assignment, which only the UI has: in drawn order, each entry
    /// with its count.
    pub fn merge(&mut self, now: &Excerpt, outside: &[(EntryKey, usize)]) {
        let mut listed: HashMap<TurnId, Vec<Hit>> = HashMap::new();
        // The matches of turns not held, by the turn held that the Daemon lists before each.
        let held: HashSet<TurnId> = now.turns().iter().map(|turn| turn.id()).collect();
        let mut unheld: HashMap<Option<TurnId>, Vec<Hit>> = HashMap::new();
        let mut newer = None;
        for found in &self.found.matches {
            let key = EntryKey::Turn {
                turn: found.turn_id,
                item: found.item_id,
            };
            let turn = if held.contains(&found.turn_id) {
                newer = Some(found.turn_id);
                listed.entry(found.turn_id).or_default()
            } else {
                unheld.entry(newer).or_default()
            };
            turn.push((key, found.occurrence));
        }
        let mut total = self.found.total;
        let mut hits = Vec::new();
        // The error comes after every turn, the banner and the Assignment before them all.
        let (newest, oldest): (Vec<_>, Vec<_>) = outside
            .iter()
            .rev()
            .partition(|(key, _)| *key == EntryKey::Error);
        let spread =
            |&(key, count): &(EntryKey, usize)| (0..count).rev().map(move |nth| (key, nth));
        total += outside.iter().map(|(_, count)| count).sum::<usize>();
        hits.extend(newest.into_iter().flat_map(spread));
        hits.extend(unheld.remove(&None).into_iter().flatten());
        // Turns from the first that was live when asked: those loaded since come before it.
        let live_from = now
            .turns()
            .iter()
            .position(|turn| self.live_end.contains(&turn.id()))
            .unwrap_or(now.turns().len());
        for (at, turn) in now.turns().iter().enumerate().rev() {
            let id = turn.id();
            let daemon = listed.remove(&id).unwrap_or_default();
            let settled = !self.live_end.contains(&id)
                && self.asked.get(&id).map_or(at < live_from, |asked| {
                    Arc::ptr_eq(asked, turn) || asked == turn
                });
            if settled {
                hits.extend(daemon);
                hits.extend(unheld.remove(&Some(id)).into_iter().flatten());
                continue;
            }
            let counted = match self.counted.remove(&id) {
                Some((of, counted)) if Arc::ptr_eq(&of, turn) => counted,
                _ => Counted::of(turn, &self.pattern),
            };
            total = total.saturating_sub(daemon.len()) + counted.total;
            hits.extend_from_slice(&counted.hits);
            self.counted.insert(id, (Arc::clone(turn), counted));
            hits.extend(unheld.remove(&Some(id)).into_iter().flatten());
        }
        hits.extend(oldest.into_iter().flat_map(spread));
        hits.truncate(MAX_MATCHES);
        self.hits = hits;
        self.total = total;
        // A match that went leaves the one now in its place. With none before, the newest.
        self.current = match self.current {
            Some((hit, at)) => self.hits.len().checked_sub(1).map(|last| {
                let at = self.place(hit).unwrap_or(at).min(last);
                (self.hits[at], at)
            }),
            None => self.hits.first().map(|&hit| (hit, 0)),
        };
    }

    /// Makes `hit` current if it is listed, and otherwise the newest match.
    pub fn choose(&mut self, hit: Option<Hit>) {
        let at = hit.and_then(|hit| self.place(hit)).unwrap_or(0);
        self.current = self.hits.get(at).map(|&hit| (hit, at));
    }

    pub fn current(&self) -> Option<Hit> {
        self.current.map(|(hit, _)| hit)
    }

    /// The current match's place among all of them, from 1 for the oldest.
    pub fn number(&self) -> Option<usize> {
        self.current.map(|(_, at)| self.total.saturating_sub(at))
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// Moves to the next match, newer or older. It goes round from one end to the other, unless
    /// some matches are past those listed: then it stops at both ends.
    pub fn walk(&mut self, newer: bool) {
        let Some((_, at)) = self.current else {
            return;
        };
        let whole = self.total <= self.hits.len();
        let last = self.hits.len() - 1;
        let at = match newer {
            true if at > 0 => at - 1,
            false if at < last => at + 1,
            true if whole => last,
            false if whole => 0,
            _ => at,
        };
        self.current = Some((self.hits[at], at));
    }

    fn place(&self, hit: Hit) -> Option<usize> {
        self.hits.iter().position(|&held| held == hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::find::Match;
    use miso_core::types::{AssistantTurn, Item, ResponseItem, Session, TurnStatus};
    use std::collections::BTreeSet;

    #[test]
    fn a_turn_loaded_into_a_gap_is_not_counted_again() {
        // The old turn looks open, as a run that began before the gap does.
        let turns: Vec<Turn> = [
            TurnStatus::AwaitingToolResponse,
            TurnStatus::Finalized,
            TurnStatus::Finalized,
        ]
        .into_iter()
        .map(|status| {
            let items = vec![Item::Response(ResponseItem::for_test("needle"))];
            let at = chrono::DateTime::UNIX_EPOCH;
            Turn::Assistant(AssistantTurn::for_test(status, at, items))
        })
        .collect();
        let excerpt = |held: &[usize], gap: usize| {
            let mut session = Session::default();
            for &n in held {
                session.turns_mut_for_test().push(turns[n].clone());
            }
            Excerpt::new(session, Arc::new(BTreeSet::from([turns[gap].id()])))
        };
        // More matches than the answer lists, as past `MAX_MATCHES`.
        let found = Found {
            total: 5,
            matches: vec![Match {
                turn_id: turns[2].id(),
                item_id: None,
                occurrence: 0,
            }],
        };
        let query = Query::try_from("needle".to_owned()).unwrap();
        let mut results = Results::new(&query, found, &excerpt(&[0, 2], 2));

        results.merge(&excerpt(&[0, 1, 2], 1), &[]);

        assert_eq!(results.total(), 5);
    }
}
