//! The Window: the part of a Session's turns a Client holds, and the Session's state. It is not a
//! Session and cannot be made into one. It does no IO and reads no clock: `missing` says what its
//! owner has to ask for, and the time is passed in.
//!
//! Replies and updates combine by the rule in `follow/assemble.rs`: the Daemon puts a reply after
//! every update it includes and before any later one. So every update is applied to the turns held
//! as it arrives, a change to a turn not held is dropped, and a reply's turns and state replace
//! what is held. A Window starts from a reply for the last turns; updates before it are dropped.
//!
//! Turns not held are marked as gaps. The live end is held: when it is not all here, `missing`
//! asks for it.

use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Instant;

use miso_core::identity::Same;
use miso_core::mcp_permissions::McpRules;
use miso_core::question::ValidatedQuestionRequest;
use miso_core::replica::NeedsAttach;
use miso_core::session_cache::SessionCache;
use miso_core::session_log::{LogLine, Seq, SessionUpdate};
use miso_core::shell_permissions::ShellRules;
use miso_core::turn::live_end_start;
use miso_core::types::event::{
    ApplyError, LiveDelta, SessionDraft, SessionEvent, SessionField, is_logged,
};
use miso_core::types::{
    CallSettings, DelegationMetadata, Excerpt, ItemId, LiveChange, LiveState, PageTurn, PlanReview,
    Restorations, RunOutcome, Session, SessionKind, SessionUsage, Todos, ToolItem, TurnId, Turns,
};
use uuid::Uuid;

use crate::protocol::{Snapshot, TurnRange, TurnsReply};

/// How many turns a Client asks for when it opens a Session.
pub const OPENING_TURNS: NonZeroUsize = NonZeroUsize::new(30).unwrap();

/// What a Client that holds Windows attaches with.
#[derive(Debug)]
pub struct Attached {
    /// The `attach` answer: the root's state, which lists its Subagents.
    pub snapshot: Box<Snapshot>,
    /// The answer to the request for the root's last turns.
    pub turns: TurnsReply,
}

/// A test stands in for both answers with the whole root.
#[cfg(any(test, feature = "test-support"))]
impl From<Snapshot> for Attached {
    fn from(snapshot: Snapshot) -> Self {
        let id = uuid::Uuid::new_v4();
        let range = TurnRange::Last { n: OPENING_TURNS };
        let session = snapshot.clone().into_session();
        let turns = TurnsReply::of(id, snapshot.seq, &session, range, crate::MAX_LINE_BYTES)
            .expect("a Session has its last turns");
        Self {
            snapshot: Box::new(crate::without_turns(snapshot)),
            turns,
        }
    }
}

/// A version of a Window: cheap to clone, and compared with `Same`.
#[derive(Clone)]
pub struct Window {
    /// The state, with the turns held in order. Never handed out: they are not all the turns.
    held: Session,
    /// The held turns with turns that are not held just before them.
    gaps: Arc<BTreeSet<TurnId>>,
    /// Whether turns that are not held may follow the last one held.
    end_gap: bool,
    /// The last log line folded in.
    seq: Seq,
    /// When each turn outside the live end was last used.
    used: Arc<SessionCache<TurnId, ()>>,
}

impl Same for Window {
    fn same(&self, other: &Self) -> bool {
        // The line folded last and the times of use show in nothing read from a version.
        let Window {
            held,
            gaps,
            end_gap,
            seq: _,
            used: _,
        } = self;
        held.same(&other.held) && *gaps == other.gaps && *end_gap == other.end_gap
    }
}

impl Window {
    /// The Window of a Session from the reply for its last turns.
    pub fn new(reply: TurnsReply, now: Instant) -> Self {
        let mut window = Self {
            held: Session::default(),
            gaps: Arc::default(),
            end_gap: false,
            seq: 0,
            used: Arc::default(),
        };
        let last = TurnRange::Last {
            n: NonZeroUsize::MAX,
        };
        window.loaded(last, reply, now);
        window
    }

    /// The Window of a Session that started while it was followed, from the first lines of its
    /// log, `Created` first: it misses nothing. `None` for lines that do not start a log.
    pub fn from_created(lines: &[LogLine], now: Instant) -> Result<Option<Self>, NeedsAttach> {
        let Some((first, rest)) = lines.split_first() else {
            return Ok(None);
        };
        if !matches!(first.event, SessionEvent::Created { .. }) {
            return Ok(None);
        }
        let mut window = Self {
            held: Session::default().fold(&first.event)?,
            gaps: Arc::default(),
            end_gap: false,
            seq: first.seq,
            used: Arc::default(),
        };
        window.apply(&SessionUpdate::Committed(rest.to_vec()), now)?;
        Ok(Some(window))
    }

    /// What is read of it.
    pub fn excerpt(&self) -> Excerpt {
        Excerpt::new(self.held.clone(), Arc::clone(&self.gaps))
    }

    /// Puts back the error a reply replaced.
    pub fn restore_error(&mut self, error: Option<Arc<miso_core::protocol::AgentError>>) {
        self.held.live_mut().restore_error(error);
    }

    /// Settles an open Assignment with `outcome`, which the Delegating Session ended it with.
    /// False when none is open.
    pub fn settle(&mut self, outcome: RunOutcome) -> bool {
        let mut draft = SessionDraft::new(self.held.clone());
        let settled = draft
            .apply_decider(|session| session.settle_delegation(outcome))
            .is_ok();
        if settled {
            self.held = draft.into_parts().0;
        }
        settled
    }

    /// Takes the answer to a request for `range`: its state, and its turns. False when there is
    /// no telling where the turns go, the turn they were asked beside having been dropped since.
    ///
    /// Turns around one that are next to nothing held replace the other turns outside the last
    /// range, as the order between the two is not known.
    pub fn loaded(&mut self, range: TurnRange, reply: TurnsReply, now: Instant) -> bool {
        let TurnsReply {
            turns,
            more_before,
            more_after,
            state,
        } = reply;
        let page: Vec<PageTurn> = turns.into_iter().map(PageTurn::from).collect();
        let paged: HashSet<TurnId> = page.iter().map(PageTurn::id).collect();
        let ends = page
            .first()
            .map(PageTurn::id)
            .zip(page.last().map(PageTurn::id));
        self.seq = state.seq;
        let state = state.into_session();
        let Some(at) = self.place(range, &paged, more_after) else {
            self.held = state.with_page(Vec::new(), Some(&self.held), 0);
            return false;
        };
        // The first turn of the reply follows what is before it when it did already, or when it
        // was asked for as what comes after a held turn.
        let joins = ends
            .is_some_and(|(first, _)| self.index(first).is_some() && !self.gaps.contains(&first))
            || matches!(range, TurnRange::After { turn, .. } if self.index(turn).is_some());

        self.held = state.with_page(page, Some(&self.held), at);
        for id in &paged {
            self.unmark(*id);
            Arc::make_mut(&mut self.used).remove(id);
        }
        if let TurnRange::Before { turn, .. } = range
            && (ends.is_some() || !more_before)
        {
            self.unmark(turn);
        }
        match ends {
            Some((first, last)) => {
                if more_before && !joins {
                    self.mark(first);
                }
                let followed = self
                    .index(last)
                    .is_some_and(|at| at + 1 < self.turns().len());
                if !followed {
                    self.end_gap = more_after;
                }
            }
            None => self.end_gap &= more_after,
        }
        self.start_times(now);
        true
    }

    /// How many of the held turns come before the reply's.
    fn place(
        &mut self,
        range: TurnRange,
        paged: &HashSet<TurnId>,
        more_after: bool,
    ) -> Option<usize> {
        let len = self.turns().len();
        let overlap = self
            .turns()
            .iter()
            .position(|turn| paged.contains(&turn.id()));
        if overlap.is_some() {
            return overlap;
        }
        match range {
            TurnRange::First { .. } => Some(0),
            TurnRange::Last { .. } => Some(len),
            TurnRange::Before { turn, .. } => self.index(turn),
            TurnRange::After { turn, .. } => self.index(turn).map(|at| at + 1),
            TurnRange::Around { .. } if !more_after => Some(len),
            TurnRange::Around { .. } if !self.end_gap => {
                for _ in 0..self.tail_start() {
                    self.take(0, true);
                }
                Some(0)
            }
            TurnRange::Around { .. } => None,
        }
    }

    /// Applies an update of this Session's feed, and whether that changed anything. After an
    /// error the Window is as it was, and its owner attaches again.
    pub fn apply(&mut self, update: &SessionUpdate, now: Instant) -> Result<bool, NeedsAttach> {
        let mut next = self.clone();
        match update {
            SessionUpdate::Committed(lines) => {
                for line in lines {
                    if line.seq > next.seq {
                        next.commit(&line.event)?;
                        next.seq = line.seq;
                    }
                }
            }
            SessionUpdate::Delta { delta, .. } => next.stream(delta)?,
            SessionUpdate::Live { change, .. } => next.apply_live(change),
        }
        let changed = !next.same(self);
        if changed && matches!(update, SessionUpdate::Committed(_)) {
            next.start_times(now);
        }
        *self = next;
        Ok(changed)
    }

    fn commit(&mut self, event: &SessionEvent) -> Result<(), ApplyError> {
        match event {
            SessionEvent::TurnUpserted { turn, after } => {
                let before = match after {
                    None => Some(0),
                    Some(after) => self.index(*after).map(|at| at + 1),
                };
                // Where no turns are missing, one that is not held is new, and joins here.
                if self.index(turn.id()).is_some() || before.is_some_and(|at| !self.gap_at(at)) {
                    self.held = self.held.fold(event)?;
                } else if self.tail_is_unlogged() {
                    // The new turn's place is named by a logged turn, and none of the last ones
                    // held is: it may belong after them.
                    self.end_gap = true;
                }
            }
            SessionEvent::TurnRemoved { turn_id } => {
                if let Some(at) = self.index(*turn_id) {
                    self.take(at, false);
                }
            }
            SessionEvent::ItemUpserted { .. } => self.held = self.held.fold_part(event)?,
            // A reply is later than the line that made the Session.
            SessionEvent::Created { .. } => {}
            SessionEvent::SessionSet(_)
            | SessionEvent::UsageRecorded { .. }
            | SessionEvent::UsageAbsorbed { .. }
            | SessionEvent::Rejected { .. } => self.held = self.held.fold(event)?,
        }
        Ok(())
    }

    fn stream(&mut self, delta: &LiveDelta) -> Result<(), ApplyError> {
        self.held = self.held.stream_part(delta)?;
        // A turn that starts ahead of a held one, or past the end, goes after what is missing.
        if let LiveDelta::AssistantTurnStarted { turn_id, .. } = delta
            && let Some(at) = self.index(*turn_id)
        {
            let missing = match self.turns().get(at + 1).map(|turn| turn.id()) {
                Some(next) => self.unmark(next),
                None => std::mem::take(&mut self.end_gap),
            };
            if missing {
                self.mark(*turn_id);
            }
        }
        Ok(())
    }

    /// Takes out the held turn at `at`. What was missing before it, or the turn itself when it
    /// is only dropped, is then missing before the next one.
    fn take(&mut self, at: usize, dropped: bool) {
        let turn_id = self.turns()[at].id();
        let removal = SessionEvent::TurnRemoved { turn_id };
        // Removing a held turn cannot fail.
        if let Ok(held) = self.held.fold(&removal) {
            self.held = held;
        }
        Arc::make_mut(&mut self.used).remove(&turn_id);
        if self.unmark(turn_id) || dropped {
            match self.turns().get(at).map(|turn| turn.id()) {
                Some(next) => self.mark(next),
                None => self.end_gap = true,
            }
        }
    }

    fn mark(&mut self, turn: TurnId) {
        Arc::make_mut(&mut self.gaps).insert(turn);
    }

    /// Whether turns were missing before `turn`, which no longer says so.
    fn unmark(&mut self, turn: TurnId) -> bool {
        // Not copied when there is nothing to take out.
        self.gaps.contains(&turn) && Arc::make_mut(&mut self.gaps).remove(&turn)
    }

    /// Starts the time of each turn that has left the live end or been loaded outside it.
    fn start_times(&mut self, now: Instant) {
        let start = self.live_end_start();
        let used = Arc::make_mut(&mut self.used);
        for (at, turn) in self.held.turns().iter().enumerate() {
            if at >= start {
                used.remove(&turn.id());
            } else if !used.contains(&turn.id()) {
                used.insert(turn.id(), (), now);
            }
        }
    }

    /// Notes that `turns` are in use: on screen, near it or selected.
    pub fn used(&mut self, turns: impl IntoIterator<Item = TurnId>, now: Instant) {
        let used = Arc::make_mut(&mut self.used);
        for turn in turns {
            used.get(&turn, now);
        }
    }

    /// Drops the turns outside the live end not used for the TTL, and returns them.
    pub fn drop_unused(&mut self, now: Instant) -> Vec<TurnId> {
        self.start_times(now);
        Arc::make_mut(&mut self.used).drop_unused(now);
        let dropped: Vec<TurnId> = self
            .turns()
            .iter()
            .take(self.live_end_start())
            .map(|turn| turn.id())
            .filter(|id| !self.used.contains(id))
            .collect();
        for id in &dropped {
            if let Some(at) = self.index(*id) {
                self.take(at, true);
            }
        }
        dropped
    }

    /// When `drop_unused` next has something to do.
    pub fn next_drop(&self) -> Option<Instant> {
        self.used.next_drop()
    }

    /// What to ask for so that the live end is held.
    pub fn missing(&self) -> Option<TurnRange> {
        let n = NonZeroUsize::MAX;
        if self.end_gap {
            return Some(TurnRange::Last { n });
        }
        let tail = self.tail_start();
        let turn = self.turns().get(tail)?.id();
        // It may start earlier when all of the last range is in it.
        (self.gaps.contains(&turn) && self.live_end_start() == tail)
            .then_some(TurnRange::Before { n, turn })
    }

    /// The turns held, in order. Turns are missing where `gap_before` and `gap_at_end` say.
    pub fn turns(&self) -> &Turns {
        self.held.turns()
    }

    /// Whether the Session has turns that are not held just before held turn `turn`.
    pub fn gap_before(&self, turn: TurnId) -> bool {
        self.gaps.contains(&turn)
    }

    /// Whether turns may be missing after the last one held.
    pub fn gap_at_end(&self) -> bool {
        self.end_gap
    }

    /// Where the live end starts in `turns`.
    pub fn live_end_start(&self) -> usize {
        let tail = self.tail_start();
        tail + live_end_start(&self.turns().clone().skip(tail))
    }

    /// Where the last range held without a gap starts.
    fn tail_start(&self) -> usize {
        self.turns()
            .iter()
            .rposition(|turn| self.gaps.contains(&turn.id()))
            .unwrap_or(0)
    }

    fn tail_is_unlogged(&self) -> bool {
        let tail = self.tail_start();
        tail < self.turns().len() && self.turns().iter().skip(tail).all(|turn| !is_logged(turn))
    }

    fn gap_at(&self, at: usize) -> bool {
        match self.turns().get(at) {
            Some(turn) => self.gaps.contains(&turn.id()),
            None => self.end_gap,
        }
    }

    fn index(&self, id: TurnId) -> Option<usize> {
        self.turns().iter().position(|turn| turn.id() == id)
    }

    /// The last log line folded in.
    pub fn seq(&self) -> Seq {
        self.seq
    }

    // The state. A reply replaces it, so what the owner sets here is set again after `loaded`.

    pub fn apply_live(&mut self, change: &LiveChange) {
        self.held = self.held.apply_live(change);
    }

    pub fn set_field(&mut self, field: SessionField) -> Result<(), ApplyError> {
        self.held = self.held.fold(&SessionEvent::SessionSet(field))?;
        Ok(())
    }

    pub fn set_settings(&mut self, settings: CallSettings) {
        let mut draft = SessionDraft::new(self.held.clone());
        *draft.settings_mut() = settings;
        self.held = draft.into_parts().0;
    }

    pub fn id(&self) -> Uuid {
        self.held.id()
    }

    pub fn kind(&self) -> &SessionKind {
        self.held.kind()
    }

    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        self.held.delegation()
    }

    pub fn settings(&self) -> &CallSettings {
        self.held.settings()
    }

    pub fn live(&self) -> &LiveState {
        self.held.live()
    }

    pub fn usage(&self) -> &SessionUsage {
        self.held.usage()
    }

    pub fn open_assignment_usage(&self) -> Option<SessionUsage> {
        self.held.open_assignment_usage()
    }

    pub fn todos(&self) -> &Todos {
        self.held.todos()
    }

    pub fn pending_restorations(&self) -> &Restorations {
        self.held.pending_restorations()
    }

    pub fn yolo(&self) -> bool {
        self.held.yolo()
    }

    pub fn shell_rules(&self) -> &ShellRules {
        self.held.shell_rules()
    }

    pub fn mcp_rules(&self) -> &McpRules {
        self.held.mcp_rules()
    }

    // What the live end says.

    /// Whether `turn` stands here as the marker of one too large to be sent.
    pub fn is_oversized(&self, turn: TurnId) -> bool {
        self.held.is_oversized(turn)
    }

    pub fn current_turn_id(&self) -> TurnId {
        self.held.current_turn_id()
    }

    pub fn has_active_assistant_turn(&self) -> bool {
        self.held.has_active_assistant_turn()
    }

    pub fn gated_calls(&self) -> Vec<&ToolItem> {
        self.held.gated_calls()
    }

    pub fn awaiting_approvals(&self) -> Vec<&ToolItem> {
        self.held.awaiting_approvals()
    }

    pub fn asked_questions(&self) -> Vec<(ItemId, ValidatedQuestionRequest)> {
        self.held.asked_questions()
    }

    pub fn plan_review(&self) -> Option<&PlanReview> {
        self.held.plan_review()
    }
}

#[cfg(test)]
mod tests;
