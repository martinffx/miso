//! The turns asked for at the edges of what is held, as the view nears them, and the dropping of
//! those not used for a while. One call is out for each gap at a time.

use super::*;
use miso_client::{ServerError, TurnRange, TurnsParams, TurnsReply};

/// How many turns are asked for at an edge.
const EDGE_TURNS: NonZeroUsize = NonZeroUsize::new(10).unwrap();

#[derive(Default)]
pub(super) struct Edges {
    /// The calls out, with the Session each is about and the turn its gap is before.
    asked: HashMap<RequestId, (Uuid, TurnId, TurnRange)>,
    /// What the view marks each gap with, by the turn it is before.
    loads: Arc<HashMap<TurnId, EdgeLoad>>,
}

impl Edges {
    fn mark(&mut self, gap: TurnId, load: EdgeLoad) {
        Arc::make_mut(&mut self.loads).insert(gap, load);
    }

    fn unmark(&mut self, gap: TurnId) {
        if self.loads.contains_key(&gap) {
            Arc::make_mut(&mut self.loads).remove(&gap);
        }
    }
}

impl Remote {
    pub(in crate::agent) fn edge_loads(&self) -> &Arc<HashMap<TurnId, EdgeLoad>> {
        &self.edges.loads
    }

    fn held(&self, session: Uuid) -> Option<&Window> {
        if session == self.root {
            Some(&self.window)
        } else {
            self.windows.get(&session)
        }
    }

    pub(in crate::agent) fn load_edge(&mut self, session_id: Uuid, gap: TurnId, newer: bool) {
        // A Window on its way takes the held one's place, and an attach brings a new one.
        let replacing = self
            .pulls
            .get(&session_id)
            .is_some_and(|pull| matches!(pull.into, windows::Target::Replacing(_)));
        if self.recovery != Recovery::Following || replacing || self.edges.loads.contains_key(&gap)
        {
            return;
        }
        let Some(window) = self
            .held(session_id)
            .filter(|window| window.gap_before(gap))
        else {
            return;
        };
        let n = EDGE_TURNS;
        let before = window
            .turns()
            .iter()
            .map(|turn| turn.id())
            .take_while(|turn| *turn != gap)
            .last();
        let range = match before.filter(|_| newer) {
            Some(turn) => TurnRange::After { n, turn },
            None => TurnRange::Before { n, turn: gap },
        };
        if !self.connection.reaches_daemon() {
            let reason = if self.connection.is_stopped() {
                DAEMON_STOPPED_REFUSAL
            } else {
                "the daemon is not reachable"
            };
            self.edges.mark(gap, EdgeLoad::Failed(reason.into()));
            return;
        }
        let id = Uuid::new_v4();
        let call = ClientCall::Turns(TurnsParams { session_id, range });
        if self.write_unasked(id, call) {
            self.edges.asked.insert(id, (session_id, gap, range));
            self.edges.mark(gap, EdgeLoad::Loading);
        }
    }

    /// Takes the reply when it answers an edge's call, and gives it back when it does not.
    pub(super) fn edge_answered(&mut self, id: RequestId, reply: TurnsReply) -> Option<TurnsReply> {
        let Some((session_id, gap, range)) = self.edges.asked.remove(&id) else {
            return Some(reply);
        };
        self.edges.unmark(gap);
        let count = |remote: &Self| remote.held(session_id).map_or(0, |w| w.turns().len());
        let before = count(self);
        // One that finds no place was asked beside a turn dropped since: the view asks again
        // from what is held now.
        let placed = self.load_into(session_id, range, reply);
        let stuck = placed
            && count(self) <= before
            && self.held(session_id).is_some_and(|w| w.gap_before(gap));
        if stuck {
            // Nothing new came: asking again at once would not end.
            let reason = "no turns came".into();
            self.edges.mark(gap, EdgeLoad::Failed(reason));
        }
        None
    }

    /// Whether `id` was an edge's call, which the Daemon refused.
    pub(super) fn edge_refused(&mut self, id: RequestId, error: &RpcError) -> bool {
        let Some((session_id, gap, _)) = self.edges.asked.remove(&id) else {
            return false;
        };
        tracing::warn!(%session_id, %error, "turns could not be loaded");
        let reason = match error {
            RpcError::Server(ServerError::UnknownTurn { .. }) => "the turn is gone".into(),
            error => error.to_string().into(),
        };
        self.edges.mark(gap, EdgeLoad::Failed(reason));
        true
    }

    /// No answer is coming for the calls that are out.
    pub(super) fn abandon_edges(&mut self, reason: &str) {
        for (_, (_, gap, _)) in std::mem::take(&mut self.edges.asked) {
            self.edges.mark(gap, EdgeLoad::Failed(reason.into()));
        }
    }

    /// Forgets every call, as the Windows they were for are replaced.
    pub(super) fn clear_edges(&mut self) {
        self.edges = Edges::default();
    }

    pub(in crate::agent) fn retry_edges(&mut self) {
        let failed = |load: &EdgeLoad| matches!(load, EdgeLoad::Failed(_));
        if self.edges.loads.values().any(failed) {
            Arc::make_mut(&mut self.edges.loads).retain(|_, load| !failed(load));
        }
    }

    pub(in crate::agent) fn use_turns(&mut self, turns: Vec<(Uuid, TurnId)>) {
        self.in_use = turns;
    }

    /// Drops from every Window the turns not used for the TTL, and publishes those that changed.
    pub(super) fn drop_unused(&mut self) {
        // With no Daemon to ask again, what is held is kept.
        if !self.connection.reaches_daemon() {
            return;
        }
        let now = self.now;
        for (session, turn) in &self.in_use {
            let window = if *session == self.root {
                Some(&mut self.window)
            } else {
                self.windows.get_mut(session)
            };
            if let Some(window) = window {
                window.used([*turn], now);
            }
        }
        if drop_due(&mut self.window, now) {
            self.published = self.visible();
        }
        let dropped: Vec<Uuid> = self
            .windows
            .iter_mut()
            .filter_map(|(id, window)| drop_due(window, now).then_some(*id))
            .collect();
        for id in dropped {
            self.publish_copy(id);
        }
    }
}

/// Whether anything was dropped.
fn drop_due(window: &mut Window, now: Instant) -> bool {
    if window.next_drop().is_none_or(|at| at > now) {
        return false;
    }
    // The turn before the live end stays: without it, whether the live end is all held is not
    // known, and all the history would be asked for (`Window::missing`).
    let before = window.live_end_start().checked_sub(1);
    let before = before.and_then(|at| window.turns().get(at)).map(|t| t.id());
    window.used(before, now);
    !window.drop_unused(now).is_empty()
}
