//! A loop's history: the turns of its Session, held or dropped. Only the loaded state gives a
//! whole `Session`. What stays when the turns are dropped is read as an `Excerpt`, and they are
//! read back by replaying the Session Log, which never writes to it.

use super::{LiveSession, join_error};
use crate::session_store::log::{LogError, Seq, read_log, replay};
use miso_core::types::event::SessionEvent;
use miso_core::types::{Excerpt, PageTurn, Session, TurnId, TurnStatus};
#[cfg(debug_assertions)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

pub(super) enum History {
    Loaded(Session),
    /// The turns are dropped.
    Unloaded(Dropped),
    /// The turns are being read back from the log.
    Loading(Dropped),
}

#[derive(Clone)]
pub(super) struct Dropped {
    /// The Session's state as it is now, holding no turns but those from an open Assistant Turn
    /// on, for its approvals, questions and Plan Review. Never a whole Session.
    state: Session,
    /// The log's last line and the turns' ids when they were dropped: what a replay must give.
    position: Seq,
    turns: Vec<TurnId>,
    /// `Session::has_own_work_to_wake`, which reads turns that `state` does not hold.
    wakes: bool,
}

impl History {
    /// The Session for its state only: while unloaded its turns are not the Session's.
    pub(super) fn state(&self) -> &Session {
        match self {
            Self::Loaded(session) => session,
            Self::Unloaded(dropped) | Self::Loading(dropped) => &dropped.state,
        }
    }

    /// While the turns are dropped, whether they gave this Session work to wake it for.
    pub(super) fn dropped_wakes(&self) -> Option<bool> {
        match self {
            Self::Loaded(_) => None,
            Self::Unloaded(dropped) | Self::Loading(dropped) => Some(dropped.wakes),
        }
    }

    /// Puts `next`, made from `state`, in its place and returns what was there.
    pub(super) fn replace(&mut self, next: Session) -> Session {
        let state = match self {
            Self::Loaded(session) => session,
            Self::Unloaded(dropped) | Self::Loading(dropped) => &mut dropped.state,
        };
        std::mem::replace(state, next)
    }
}

/// The reading back of a dropped history, which runs away from its Live Session.
pub struct HistoryLoad {
    path: PathBuf,
    dropped: Dropped,
}

/// What a `HistoryLoad` read, for `LiveSession::finish_load`.
pub struct HistoryRead(Result<Session, LogError>);

impl HistoryLoad {
    /// Replays the log on the blocking pool and checks that it gives what was dropped.
    pub async fn read(self) -> HistoryRead {
        let read = tokio::task::spawn_blocking(move || self.replay()).await;
        HistoryRead(read.map_err(join_error).and_then(|read| read))
    }

    /// The log must end at the line it ended at, and replay to the same turns, by id, under the
    /// same logged state.
    fn replay(self) -> Result<Session, LogError> {
        let lines = read_log(&self.path)?;
        if lines.last().map_or(0, |line| line.seq) != self.dropped.position {
            return Err(LogError::Changed);
        }
        let session = replay(&lines)?.ok_or(LogError::Changed)?;
        let logged = |session: &Session| {
            serde_json::to_value(session.without_turns().logged_snapshot())
                .map_err(std::io::Error::from)
        };
        let turns = session.turns().iter().map(|turn| turn.id());
        if !turns.eq(self.dropped.turns.iter().copied())
            || logged(&session)? != logged(&self.dropped.state)?
        {
            return Err(LogError::Changed);
        }
        Ok(session)
    }
}

impl LiveSession {
    /// The whole Session; `None` while its history is unloaded or loading.
    pub fn loaded(&self) -> Option<&Session> {
        match &self.history {
            History::Loaded(session) => Some(session),
            History::Unloaded(_) | History::Loading(_) => None,
        }
    }

    pub fn id(&self) -> Uuid {
        self.history.state().id()
    }

    /// The id of the Session's last turn, whether or not its history is loaded.
    pub fn last_turn_id(&self) -> Option<TurnId> {
        match &self.history {
            History::Loaded(session) => session.turns().back().map(|turn| turn.id()),
            History::Unloaded(dropped) | History::Loading(dropped) => dropped.turns.last().copied(),
        }
    }

    /// The Session's state, whether or not its history is loaded: while it is not, the turns held
    /// are at most those of the prompts that wait on the user.
    pub fn excerpt(&self) -> Excerpt {
        match &self.history {
            History::Loaded(session) => Excerpt::from(session),
            History::Unloaded(dropped) | History::Loading(dropped) => {
                let first = dropped.state.turns().front().map(|turn| turn.id());
                let whole = first.is_some() && first == dropped.turns.first().copied();
                let gaps = (!whole).then(|| first.unwrap_or_else(TurnId::nil));
                Excerpt::new(dropped.state.clone(), Arc::new(gaps.into_iter().collect()))
            }
        }
    }

    /// Drops the history, once the log has all of it. `false`, with nothing dropped, while work
    /// runs or a request is open, with no turns, and when it is not loaded. An error says the log
    /// does not have every change, and the history stays.
    pub async fn unload(&mut self) -> Result<bool, LogError> {
        let Some(session) = self.loaded() else {
            return Ok(false);
        };
        let idle = !session.turns().is_empty()
            && !session.is_executing()
            && !session.is_in_flight()
            && session.live().external_permissions().is_empty();
        if !idle || self.open_request.is_some() {
            return Ok(false);
        }
        self.last_saved().await?;
        let position = self.log().ok_or(LogError::Unsaved)?.next_seq() - 1;
        #[cfg(debug_assertions)]
        {
            let (held, path) = (self.session().clone(), self.log_path());
            let checked = tokio::task::spawn_blocking(move || check_log_replays_to(&held, &path));
            if let Err(failure) = checked.await.map_err(join_error)? {
                self.fail_replay_check(&failure);
            }
        }
        self.answer_turn_facts();
        let session = self.session();
        // The open Assistant Turn waits on the user, since nothing runs.
        let open = session.turns().iter().rposition(|turn| {
            turn.as_assistant()
                .is_some_and(|turn| turn.status() == TurnStatus::AwaitingToolResponse)
        });
        let live_end = session
            .turns()
            .iter()
            .skip(open.unwrap_or(session.turns().len()))
            .map(|turn| PageTurn::Whole(Arc::clone(turn)))
            .collect();
        let dropped = Dropped {
            state: session.without_turns().with_page(live_end, None, 0),
            position,
            turns: session.turns().iter().map(|turn| turn.id()).collect(),
            wakes: session.has_own_work_to_wake(),
        };
        self.history = History::Unloaded(dropped);
        // The followers' start lets the turns go too.
        self.sync_feed();
        Ok(true)
    }

    /// Starts reading an unloaded history back; `None` when it is loaded or already loading. The
    /// history stays `Loading` until `finish_load` is given what was read.
    pub fn start_load(&mut self) -> Option<HistoryLoad> {
        let History::Unloaded(dropped) = &self.history else {
            return None;
        };
        let dropped = dropped.clone();
        let load = HistoryLoad {
            path: self.log_path(),
            dropped: dropped.clone(),
        };
        self.history = History::Loading(dropped);
        Some(load)
    }

    /// Puts the turns read under the state as it is now. A failed read leaves the history
    /// unloaded, for the next `start_load`.
    pub fn finish_load(&mut self, read: HistoryRead) -> Result<(), LogError> {
        let History::Loading(dropped) = &self.history else {
            return Ok(());
        };
        let dropped = dropped.clone();
        match read.0 {
            Ok(replayed) => {
                let session = dropped.state.with_page(Vec::new(), Some(&replayed), 0);
                self.history = History::Loaded(session);
                // The followers' start shares these turns again.
                self.sync_feed();
                Ok(())
            }
            Err(error) => {
                self.history = History::Unloaded(dropped);
                Err(error)
            }
        }
    }

    /// A change that the log takes needs the history: what decides it reads the turns.
    pub(super) fn check_writable(&self, events: &[SessionEvent]) -> Result<(), LogError> {
        if events.is_empty() || self.loaded().is_some() {
            Ok(())
        } else {
            Err(LogError::Unloaded)
        }
    }

    /// Panics. In a test build it ends the run instead, unless the test edited this Session
    /// without its log: a loop's task is dropped when the runtime shuts down, where the runtime
    /// swallows its panic and the test would pass.
    #[cfg(debug_assertions)]
    pub(super) fn fail_replay_check(&self, failure: &str) -> ! {
        #[cfg(any(test, feature = "test-support"))]
        if !self.edited_for_test {
            use std::io::Write;
            let thread = std::thread::current();
            let _ = writeln!(
                std::io::stderr(),
                "thread '{}': {failure}",
                thread.name().unwrap_or("unnamed")
            );
            std::process::exit(101);
        }
        panic!("{failure}");
    }
}

/// Whether replaying the log at `path` gives `session`; what differs if not.
#[cfg(debug_assertions)]
pub(super) fn check_log_replays_to(session: &Session, path: &Path) -> Result<(), String> {
    match crate::session_store::log::replay_log(path) {
        Ok(Some(replayed)) => match (replayed.durable_value(), session.durable_value()) {
            (Ok(replayed), Ok(published)) if replayed == published => Ok(()),
            (Ok(replayed), Ok(published)) => Err(format!(
                "the session log does not replay to the published Session\n replayed: {replayed:?}\n published: {published:?}"
            )),
            (replayed, published) => Err(format!(
                "a Session did not serialise for the replay check: replayed {:?}, published {:?}",
                replayed.err(),
                published.err()
            )),
        },
        Ok(None) => Ok(()),
        Err(error) => Err(format!("the session log does not replay: {error}")),
    }
}
