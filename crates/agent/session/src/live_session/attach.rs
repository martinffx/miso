//! Following a Live Session: a snapshot or the logged lines to start from, then every committed
//! line and live delta as it happens. The feed is reachable through a cloneable `FeedHandle`, so a
//! client attaches while the loop that owns the Live Session is busy or suspended.

use super::child_feeds::ChildFeeds;
use super::{LiveSession, lock};
use crate::session_store::log::{LogError, LogFlusher, LogLine, Seq, SessionLog, read_log};
use miso_core::identity::Same;
use miso_core::provider::types::ProviderPause;
pub(crate) use miso_core::session_log::SessionUpdate;
use miso_core::types::event::{DraftDelta, DraftUpdate};
use miso_core::types::{ContextBreakdown, Continuation, Session};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

/// How many updates a receiver may fall behind before it is told it lagged.
pub(super) const UPDATE_CAPACITY: usize = 1024;

/// The sending half of a feed's broadcast, behind a trait object so that `LiveSession`'s auto
/// traits (`Send` in the loop's spawned futures) are not derived through `SessionUpdate`'s whole
/// Session graph, which overflows the compiler's recursion limit. The Live Session alone holds it,
/// so the feed ends when the Live Session drops it.
pub(super) trait Followers: Send + Sync {
    fn send(&self, update: SessionUpdate);
    fn count(&self) -> usize;
}

/// The subscribing half of a feed's broadcast: it never keeps the feed open.
pub(super) trait Subscribe: Send + Sync {
    /// A receiver of the feed, and how many updates were sent before it. It is called under the
    /// lock every update is sent under, so the two agree.
    fn subscribe(&self) -> (broadcast::Receiver<SessionUpdate>, u64);
}

struct Sending {
    sender: broadcast::Sender<SessionUpdate>,
    sent: Arc<AtomicU64>,
}

impl Followers for Sending {
    fn send(&self, update: SessionUpdate) {
        self.sent.fetch_add(1, Ordering::Relaxed);
        let _ = self.sender.send(update);
    }
    fn count(&self) -> usize {
        self.sender.receiver_count()
    }
}

struct Subscribing {
    sender: broadcast::WeakSender<SessionUpdate>,
    sent: Arc<AtomicU64>,
}

impl Subscribe for Subscribing {
    /// Once the feed has ended, a receiver that is already closed.
    fn subscribe(&self) -> (broadcast::Receiver<SessionUpdate>, u64) {
        let updates = self.sender.upgrade().map_or_else(
            || broadcast::channel::<SessionUpdate>(1).1,
            |sender| sender.subscribe(),
        );
        (updates, self.sent.load(Ordering::Relaxed))
    }
}

/// Both halves of one broadcast channel: the strong half sends and counts, the weak half
/// subscribes.
pub(super) fn followers() -> (Box<dyn Followers>, Box<dyn Subscribe>) {
    let sender = broadcast::channel::<SessionUpdate>(UPDATE_CAPACITY).0;
    let sent = Arc::new(AtomicU64::new(0));
    let subscribing = Subscribing {
        sender: sender.downgrade(),
        sent: Arc::clone(&sent),
    };
    (Box::new(Sending { sender, sent }), Box::new(subscribing))
}

/// What a Live Session holds of its feed: the sending half, whose drop ends the feed, and the
/// handle clients follow through.
pub(super) struct Feed {
    pub(super) followers: Box<dyn Followers>,
    pub(super) handle: FeedHandle,
}

impl Feed {
    pub(super) fn new(
        flusher: Arc<Mutex<Option<LogFlusher>>>,
        log: Option<&SessionLog>,
        session: &Session,
    ) -> Self {
        let (followers, subscribe) = followers();
        Self {
            followers,
            handle: FeedHandle::new(flusher, log, session, subscribe),
        }
    }
}

/// What a client needs to start from, kept in step with the log by the Live Session. It changes
/// under the same lock as the broadcast, so a client that subscribes and reads it never misses a
/// line between the two.
struct FeedState {
    followers: Box<dyn Subscribe>,
    /// The seq of the last line handed to the log; 0 with no log.
    seq: Seq,
    /// The Session as of that line: while a request holds commits, the Session before them.
    /// While the history is dropped, the state and the turns from an open Assistant Turn on.
    session: Session,
    /// Set while the history is dropped: `Session::has_own_work_to_wake` of the whole Session.
    dropped_wakes: Option<bool>,
    /// The open log, if there is one.
    path: Option<PathBuf>,
}

/// A cloneable way to follow one Live Session without a command to its loop. It sees the Session
/// as of the last written line, and subscribes followers to what is written next. A handle never
/// keeps the feed open: the feed ends when its Live Session drops or closes its log.
#[derive(Clone)]
pub struct FeedHandle {
    state: Arc<Mutex<FeedState>>,
    /// The Live Session's barrier on whichever log is open.
    flusher: Arc<Mutex<Option<LogFlusher>>>,
    /// The Subagents of this root; empty for a child's own feed.
    children: ChildFeeds,
}

impl FeedHandle {
    fn new(
        flusher: Arc<Mutex<Option<LogFlusher>>>,
        log: Option<&SessionLog>,
        session: &Session,
        followers: Box<dyn Subscribe>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(FeedState {
                followers,
                seq: log.map_or(0, |log| log.next_seq() - 1),
                session: session.clone(),
                dropped_wakes: None,
                path: log.map(|log| log.path().to_path_buf()),
            })),
            flusher,
            children: ChildFeeds::default(),
        }
    }

    /// Returns once every line handed to the log so far can be read from it. Blocks: from async
    /// code call it on the blocking pool.
    pub fn flush_blocking(&self) -> Result<(), LogError> {
        let flusher = lock(&self.flusher).clone();
        flusher.map_or(Ok(()), |flusher| flusher.flush())
    }

    /// The Subagents of this feed's Live Session, shared by every clone.
    pub fn children(&self) -> ChildFeeds {
        self.children.clone()
    }

    /// The Session as of the last written line. While its history is dropped it holds no turns
    /// but those from an open Assistant Turn on, which is enough for its state, for what runs
    /// (`is_executing`, `is_running_command`, `holds_root_open`) and for its open prompts.
    pub fn session(&self) -> Session {
        lock(&self.state).session.clone()
    }

    /// Whether this feed's Session, or a Subagent of its root, has work that loading it would
    /// continue (`Session::has_work_to_wake`): a turn or message that is executing, its own or a
    /// Subagent's. A Session that only waits for an approval or an answer has none. It reads the
    /// Session as of the last written line, under the feed's lock, and sends no command.
    pub fn has_work_to_wake(&self) -> bool {
        let children = self.children.sessions();
        let children = children.iter().map(|child| &child.session);
        let (session, dropped_wakes) = {
            let state = lock(&self.state);
            (state.session.clone(), state.dropped_wakes)
        };
        match dropped_wakes {
            None => session.has_work_to_wake(children),
            Some(own) => {
                session.continuation() != Continuation::Stopped
                    && (own || session.has_subagent_work_to_wake(children))
            }
        }
    }

    /// Whether this Subagent's feed keeps its root open (`Session::holds_root_open`).
    pub fn holds_root_open(&self) -> bool {
        lock(&self.state).session.holds_root_open()
    }

    /// A client started on a snapshot: the subscription and the Session are taken in one step,
    /// so each update is either in the Session or is still to come. `None` while the history is
    /// dropped: the loop that owns it loads it first.
    pub fn follow(&self) -> Option<Attachment> {
        let (attachment, _, dropped) = self.subscribe();
        (!dropped).then_some(attachment)
    }

    /// `follow`, with the path of the open log.
    fn subscribe(&self) -> (Attachment, Option<PathBuf>, bool) {
        let state = lock(&self.state);
        let (updates, position) = state.followers.subscribe();
        let attachment = Attachment {
            session_id: state.session.id(),
            start: Start::Snapshot {
                seq: state.seq,
                session: Box::new(state.session.clone()),
            },
            updates,
            provider_pause: state.session.live().provider_pause(),
            context_breakdown: state.session.live().context_breakdown().cloned(),
            assignment_number: state
                .session
                .delegation()
                .map(|delegation| delegation.assignment_number()),
            runtime_capabilities: state.session.live().runtime_capabilities().cloned(),
            external_permissions: state.session.live().external_permissions().clone(),
            position,
            seen: state.seq,
        };
        (
            attachment,
            state.path.clone(),
            state.dropped_wakes.is_some(),
        )
    }

    /// Subscribes first, then starts the client: a snapshot when `since` is `None` or beyond the
    /// last written seq (a client of an older log), else the lines after `since`, read off the
    /// runtime's threads. Lines the receiver also carries are dropped by `Attachment::recv`.
    pub async fn attach(&self, since: Option<Seq>) -> Result<Attachment, LogError> {
        let (mut attachment, path, dropped) = self.subscribe();
        if let Some(since) = since.filter(|since| *since <= attachment.seen) {
            let lines = self.lines_after(since, attachment.seen, path).await?;
            attachment.seen = lines.last().map_or(since, |line| line.seq);
            attachment.start = Start::Events(lines);
        } else if dropped {
            return Err(LogError::Unloaded);
        }
        Ok(attachment)
    }

    /// The written lines after `since`, which is at most the last written seq `current`.
    async fn lines_after(
        &self,
        since: Seq,
        current: Seq,
        path: Option<PathBuf>,
    ) -> Result<Vec<LogLine>, LogError> {
        let Some(path) = path.filter(|_| since < current) else {
            return Ok(Vec::new());
        };
        let flusher = lock(&self.flusher).clone().ok_or(LogError::Poisoned)?;
        tokio::task::spawn_blocking(move || {
            // Lines handed to the writer may not be readable yet.
            flusher.flush()?;
            let lines = read_log(&path)?;
            Ok(lines
                .into_iter()
                .filter(|line| line.seq > since && line.seq <= current)
                .collect())
        })
        .await
        .map_err(super::join_error)?
    }
}

/// Where an attached client starts.
#[derive(Debug, Clone)]
pub enum Start {
    /// The Session as of the last written line `seq`. A request's held commits are not in it
    /// until the request finishes, so `session` and `seq` always agree; a delta may then touch
    /// something the snapshot lacks, and a client skips a delta it cannot apply.
    Snapshot { seq: Seq, session: Box<Session> },
    /// The lines after the client's last seq, in order; empty when it is up to date. Streaming
    /// state is not in lines: it arrives as deltas from here on.
    Events(Vec<LogLine>),
}

/// The receiver fell behind and missed updates. Deltas are never logged, so they cannot be
/// replayed: attach again with no seq, for a snapshot, not with the last seq seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the client fell {0} updates behind")]
pub struct Lagged(pub u64);

pub struct Attachment {
    /// The Session followed. Seqs are positions in its log only: a client that sees another id on
    /// a later attach holds nothing of this one.
    pub session_id: Uuid,
    pub start: Start,
    pub updates: broadcast::Receiver<SessionUpdate>,
    /// The Provider Pause on when the updates begin. Lines do not hold it; a later change to it
    /// arrives as an update.
    pub provider_pause: Option<ProviderPause>,
    /// The Context Breakdown at the subscription point, before any queued updates.
    pub context_breakdown: Option<Arc<ContextBreakdown>>,
    /// The Assignment `session_id` was on at the subscription point, `None` for a root: the number
    /// its `ChildEnded` names, which an end of an older Assignment is not.
    pub assignment_number: Option<u32>,
    /// How many updates of this feed came before `updates`, and then before its next one: a
    /// place in the feed that another attachment of it can be compared with.
    pub position: u64,
    /// A follower joining a running Subagent needs the CLI's choices at the same sequence.
    pub runtime_capabilities: Option<Arc<miso_core::types::RuntimeCapabilities>>,
    pub external_permissions: Arc<Vec<miso_core::types::ExternalPermission>>,
    /// The last seq the start covered: lines at or below it are the overlap.
    seen: Seq,
}

impl Attachment {
    /// The next update, with lines the start already covered dropped. `Lagged` is a gap: attach
    /// again with `None`. `None` means the Live Session closed its log (a new Session, or a
    /// turnless root's log deleted) or ended: attach again with `attach(None)`, not with the last
    /// seq, which may belong to another log; compare `session_id` to see whether the Session
    /// changed.
    pub async fn recv(&mut self) -> Result<Option<SessionUpdate>, Lagged> {
        loop {
            let received = self.updates.recv().await;
            if received.is_ok() {
                self.position += 1;
            }
            match received {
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
    /// A handle that follows this Live Session without a command to its loop. Take it before the
    /// Live Session moves into the loop.
    pub fn feed_handle(&self) -> FeedHandle {
        self.feed.handle.clone()
    }

    /// Starts a client on this Live Session's feed (see `FeedHandle::attach`).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn attach(&self, since: Option<Seq>) -> Result<Attachment, LogError> {
        self.feed.handle.attach(since).await
    }

    /// The seq of the last line handed to the log; 0 with no log.
    pub fn written_seq(&self) -> Seq {
        self.log().map_or(0, |log| log.next_seq() - 1)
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
            None => self.history.state(),
        }
    }

    /// Brings the feed's start state up to what the log and the Session are now.
    fn sync_state(&self, state: &mut FeedState) {
        state.seq = self.written_seq();
        let session = self.written_session();
        let dropped_wakes = self.history.dropped_wakes();
        if state.dropped_wakes.is_some() != dropped_wakes.is_some() || !state.session.same(session)
        {
            state.session = session.clone();
            state.dropped_wakes = dropped_wakes;
        }
        let path = self.log().map(SessionLog::path);
        if state.path.as_deref() != path {
            state.path = path.map(std::path::Path::to_path_buf);
        }
    }

    /// Brings the feed's start state up to what the log and the Session are now, then lets `then`
    /// act on the followers under the same lock.
    fn with_feed(&self, then: impl FnOnce(&dyn Followers)) {
        let mut state = lock(&self.feed.handle.state);
        self.sync_state(&mut state);
        then(self.feed.followers.as_ref());
    }

    /// Records what the log and the Session are now for the clients that attach next.
    pub(super) fn sync_feed(&self) {
        self.with_feed(|_| {});
    }

    /// Tells followers what a write put in the log, with the draft's streaming and live changes
    /// between the lines they follow, in the order the draft applied them. `created` says the
    /// first line is the `Created` the commit opened the log with, ahead of the draft's own
    /// events.
    pub(super) fn broadcast_batch(
        &self,
        lines: &[LogLine],
        created: bool,
        deltas: Vec<DraftDelta>,
    ) {
        let own_start = usize::from(created);
        let written = self.written_seq();
        self.with_feed(|followers| {
            if followers.count() == 0 {
                return;
            }
            let mut sent = 0;
            for DraftDelta {
                after_events,
                update,
            } in deltas
            {
                let upto = (own_start + after_events).min(lines.len());
                if upto > sent {
                    followers.send(SessionUpdate::Committed(lines[sent..upto].to_vec()));
                    sent = upto;
                }
                let after_seq = match sent {
                    0 => lines.first().map_or(written, |line| line.seq - 1),
                    sent => lines[sent - 1].seq,
                };
                followers.send(SessionUpdate::from_draft(after_seq, update));
            }
            if sent < lines.len() {
                followers.send(SessionUpdate::Committed(lines[sent..].to_vec()));
            }
        });
    }

    /// Closes the followers' channel: they see the end and attach again to the log that follows.
    pub(super) fn restart_followers(&mut self) {
        let (strong, weak) = followers();
        let mut state = lock(&self.feed.handle.state);
        self.sync_state(&mut state);
        state.followers = weak;
        // The old strong half drops here, so the old followers see the end.
        self.feed.followers = strong;
    }

    /// Sends one streaming or live change after the last written line.
    pub(super) fn broadcast_update(&self, update: &DraftUpdate) {
        let after_seq = self.written_seq();
        self.with_feed(|followers| {
            if followers.count() > 0 {
                followers.send(SessionUpdate::from_draft(after_seq, update.clone()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::types::event::{Rejection, SessionEvent};

    fn line(seq: Seq) -> LogLine {
        LogLine {
            seq,
            at: chrono::Utc::now(),
            request_id: None,
            event: SessionEvent::Rejected {
                reason: Rejection::TurnMoved,
            },
            end: true,
        }
    }

    #[tokio::test]
    async fn an_attachment_drops_the_lines_its_start_already_covered_and_sees_the_feed_end() {
        let (feed, updates) = broadcast::channel(8);
        let mut attached = Attachment {
            session_id: Uuid::nil(),
            start: Start::Events(vec![line(1), line(2)]),
            updates,
            provider_pause: None,
            context_breakdown: None,
            assignment_number: None,
            position: 0,
            runtime_capabilities: None,
            external_permissions: Arc::default(),
            seen: 2,
        };

        // A commit racing the attach reaches the receiver once, even if the start also read it.
        feed.send(SessionUpdate::Committed(vec![line(2), line(3)]))
            .unwrap();
        feed.send(SessionUpdate::Committed(vec![line(1)])).unwrap();
        drop(feed);

        let Some(SessionUpdate::Committed(lines)) = attached.recv().await.unwrap() else {
            panic!("expected the new line");
        };
        assert_eq!(lines.iter().map(|l| l.seq).collect::<Vec<_>>(), [3]);
        assert!(attached.recv().await.unwrap().is_none());
    }
}
