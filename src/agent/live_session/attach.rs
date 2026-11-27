//! Following a Live Session: a snapshot or the logged lines to start from, then every committed
//! line and live delta as it happens.

use super::LiveSession;
use crate::agent::types::Session;
use crate::agent::types::event::{DraftDelta, LiveDelta};
use crate::session_store::log::{LogError, LogLine, Seq, read_log};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

/// How many updates a receiver may fall behind before it is told it lagged.
pub(super) const UPDATE_CAPACITY: usize = 1024;

/// The broadcast behind `LiveSession::updates`, behind a trait object so that `LiveSession`'s
/// auto traits (`Send` in the loop's spawned futures) are not derived through `SessionUpdate`'s
/// whole Session graph, which overflows the compiler's recursion limit.
pub(super) trait Followers: Send + Sync {
    fn subscribe(&self) -> broadcast::Receiver<SessionUpdate>;
    fn send(&self, update: SessionUpdate);
    fn count(&self) -> usize;
}

impl Followers for broadcast::Sender<SessionUpdate> {
    fn subscribe(&self) -> broadcast::Receiver<SessionUpdate> {
        broadcast::Sender::subscribe(self)
    }
    fn send(&self, update: SessionUpdate) {
        let _ = broadcast::Sender::send(self, update);
    }
    fn count(&self) -> usize {
        self.receiver_count()
    }
}

pub(super) fn followers() -> Box<dyn Followers> {
    Box::new(broadcast::channel::<SessionUpdate>(UPDATE_CAPACITY).0)
}

/// Where an attached client starts.
#[derive(Debug, Clone)]
pub(crate) enum Start {
    /// The Session as of the last written line `seq`. A request's held commits are not in it
    /// until the request finishes, so `session` and `seq` always agree; a delta may then touch
    /// something the snapshot lacks, and a client skips a delta it cannot apply.
    Snapshot { seq: Seq, session: Box<Session> },
    /// The lines after the client's last seq, in order; empty when it is up to date. Streaming
    /// state is not in lines: it arrives as deltas from here on.
    Events(Vec<LogLine>),
}

/// What a followed Live Session sends.
#[derive(Debug, Clone)]
pub(crate) enum SessionUpdate {
    /// One written batch, numbered, in seq order. It may be only part of a commit, split around draft
    /// deltas at decider boundaries; only the last chunk carries `end`.
    Committed(Vec<LogLine>),
    /// A streaming change, applied after the line `after_seq`. Never logged.
    Delta { after_seq: Seq, delta: LiveDelta },
}

/// The receiver fell behind and missed updates. Deltas are never logged, so they cannot be
/// replayed: attach again with no seq, for a snapshot, not with the last seq seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the client fell {0} updates behind")]
pub(crate) struct Lagged(pub(crate) u64);

pub(crate) struct Attachment {
    /// The Session followed. Seqs are positions in its log only: a client that sees another id on
    /// a later attach holds nothing of this one.
    pub(crate) session_id: Uuid,
    pub(crate) start: Start,
    pub(crate) updates: broadcast::Receiver<SessionUpdate>,
    /// The last seq the start covered: lines at or below it are the overlap.
    seen: Seq,
}

impl Attachment {
    /// The next update, with lines the start already covered dropped. `Lagged` is a gap: attach
    /// again with `None`. `None` means the Live Session closed its log (a new Session, or a
    /// turnless root's log deleted) or ended: attach again with `attach(None)`, not with the last
    /// seq, which may belong to another log; compare `session_id` to see whether the Session
    /// changed.
    pub(crate) async fn recv(&mut self) -> Result<Option<SessionUpdate>, Lagged> {
        loop {
            match self.updates.recv().await {
                Ok(SessionUpdate::Committed(mut lines)) => {
                    lines.retain(|line| line.seq > self.seen);
                    if let Some(last) = lines.last() {
                        self.seen = last.seq;
                        return Ok(Some(SessionUpdate::Committed(lines)));
                    }
                }
                Ok(delta) => return Ok(Some(delta)),
                Err(RecvError::Lagged(skipped)) => return Err(Lagged(skipped)),
                Err(RecvError::Closed) => return Ok(None),
            }
        }
    }
}

impl LiveSession {
    /// Subscribes first, then starts the client: a snapshot when `since` is `None` or beyond the
    /// last written seq (a client of an older log), else the lines after `since`, read off the
    /// runtime's threads. Lines the receiver also carries are dropped by `Attachment::recv`.
    pub(crate) async fn attach(&mut self, since: Option<Seq>) -> Result<Attachment, LogError> {
        let updates = self.updates.subscribe();
        let current = self.written_seq();
        let start = match since {
            Some(since) if since <= current => Start::Events(self.lines_after(since).await?),
            _ => Start::Snapshot {
                seq: current,
                session: Box::new(self.written_session().clone()),
            },
        };
        let seen = match &start {
            Start::Snapshot { seq, .. } => *seq,
            Start::Events(lines) => lines.last().map_or(since.unwrap_or(0), |line| line.seq),
        };
        Ok(Attachment {
            session_id: self.session.id(),
            start,
            updates,
            seen,
        })
    }

    /// The written lines after `since`, which is at most the last written seq.
    async fn lines_after(&self, since: Seq) -> Result<Vec<LogLine>, LogError> {
        let Some(log) = self.log.as_ref().filter(|_| since < self.written_seq()) else {
            return Ok(Vec::new());
        };
        let path = log.path().to_path_buf();
        let flusher = log.flusher()?;
        tokio::task::spawn_blocking(move || {
            // Lines handed to the writer may not be readable yet.
            flusher.flush()?;
            let lines = read_log(&path)?;
            Ok(lines.into_iter().filter(|line| line.seq > since).collect())
        })
        .await
        .map_err(|error| LogError::Io(std::io::Error::other(error.to_string())))?
    }

    /// The seq of the last line handed to the log; 0 with no log.
    fn written_seq(&self) -> Seq {
        self.log.as_ref().map_or(0, |log| log.next_seq() - 1)
    }

    /// The Session as of the last written line: while a request holds commits, the Session before
    /// them.
    fn written_session(&self) -> &Session {
        match self
            .open_request
            .as_ref()
            .and_then(|open| open.before.as_ref())
        {
            Some(before) => before,
            None => &self.session,
        }
    }

    /// Tells followers what a write put in the log, with the draft's streaming changes between
    /// the lines they follow, in the order the draft applied them. `created` says the first line
    /// is the `Created` the commit opened the log with, ahead of the draft's own events.
    pub(super) fn broadcast_batch(
        &self,
        lines: &[LogLine],
        created: bool,
        deltas: Vec<DraftDelta>,
    ) {
        if self.updates.count() == 0 {
            return;
        }
        let own_start = usize::from(created);
        let mut sent = 0;
        for DraftDelta {
            after_events,
            delta,
        } in deltas
        {
            let upto = (own_start + after_events).min(lines.len());
            if upto > sent {
                self.updates
                    .send(SessionUpdate::Committed(lines[sent..upto].to_vec()));
                sent = upto;
            }
            let after_seq = match sent {
                0 => lines
                    .first()
                    .map_or_else(|| self.written_seq(), |line| line.seq - 1),
                sent => lines[sent - 1].seq,
            };
            self.updates.send(SessionUpdate::Delta { after_seq, delta });
        }
        if sent < lines.len() {
            self.updates
                .send(SessionUpdate::Committed(lines[sent..].to_vec()));
        }
    }

    /// Closes the followers' channel: they see the end and attach again to the log that follows.
    pub(super) fn restart_followers(&mut self) {
        self.updates = followers();
    }

    pub(super) fn broadcast_delta(&self, delta: &LiveDelta) {
        if self.updates.count() > 0 {
            self.updates.send(SessionUpdate::Delta {
                after_seq: self.written_seq(),
                delta: delta.clone(),
            });
        }
    }
}
