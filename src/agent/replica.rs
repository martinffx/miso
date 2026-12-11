//! A Replica: a copy of a followed Session, folded from the Session Updates of its Feed. It is
//! the one fold of a Feed's updates, shared by every follower (a Client's store, a subagent's
//! parent), and does no IO: what to do when it cannot follow is the caller's. A follower may
//! overlay its own state on its Replica (a Remote adds stored settings, child copies and local
//! errors); the Replica itself tracks only the followed Session.

use crate::agent::live_session::attach::SessionUpdate;
use crate::agent::types::Session;
use crate::agent::types::event::ApplyError;
use crate::session_store::log::Seq;

/// An update did not fold, so the Replica is no longer the Session it follows: the follower
/// attaches again for a Snapshot. The Replica is left as it was.
#[derive(Debug, thiserror::Error)]
#[error("an update did not fold: {0}")]
pub(crate) struct NeedsAttach(#[from] ApplyError);

pub(crate) struct Replica {
    session: Session,
    /// The last log line folded into `session`.
    seq: Seq,
}

impl Replica {
    /// A Replica of `session` as of line `seq`.
    pub(crate) fn new(seq: Seq, session: Session) -> Self {
        Self { session, seq }
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    pub(crate) fn seq(&self) -> Seq {
        self.seq
    }

    /// Folds `update` in. Committed lines at or before `seq` are already folded and are skipped; the
    /// rest fold one by one and are validated once, as a decider's events are one change and a
    /// line alone may leave an invalid Session. An update that changes nothing keeps the Session.
    pub(crate) fn apply(&mut self, update: &SessionUpdate) -> Result<(), NeedsAttach> {
        match update {
            SessionUpdate::Committed(lines) => {
                let mut next = self.session.clone();
                let mut seq = self.seq;
                for line in lines.iter().filter(|line| line.seq > self.seq) {
                    next = next.fold(&line.event)?;
                    seq = line.seq;
                }
                if seq != self.seq {
                    next.validate_folded()?;
                    self.seq = seq;
                    self.session = next;
                }
            }
            SessionUpdate::Delta { delta, .. } => self.session = self.session.stream(delta)?,
            SessionUpdate::Live { change, .. } => self.session = self.session.apply_live(change),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
