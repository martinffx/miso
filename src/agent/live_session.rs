use crate::agent::types::event::{
    ApplyError, DraftDelta, LiveDelta, SessionDraft, SessionEvent, SessionField,
};
use crate::agent::types::{CallSettings, RunOutcome, Session, SessionKind, TurnId};
use crate::config::{Config, ModelId};
use crate::identity::Same;
use crate::project::SessionOrigin;
use crate::session_store::log::{LogError, LogFlusher, RequestId, Seq, SessionLog};
use crate::session_store::{SessionStore, SessionStoreError};
use chrono::Utc;
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

// Nothing in the default flow calls it yet: the daemon (ADR-0015) is its consumer.
#[cfg(feature = "daemon")]
#[expect(dead_code, reason = "attach is consumed by the daemon, not yet wired")]
pub(crate) mod attach;
mod requests;
mod write_failure;
pub(crate) use requests::SharedReplies;
use requests::{Known, OpenRequest, RequestIndex};

/// The log lines one commit took.
pub(crate) type SeqRange = RangeInclusive<Seq>;

/// What one write put in the log.
struct Written {
    /// The lines of the commit's own events: the batch without a `Created` line that opened
    /// the log. Empty when nothing was written.
    own: SeqRange,
    /// Whether the batch opened the log with a `Created` line of its own.
    #[cfg(feature = "daemon")]
    created: bool,
    /// The lines the log took, for followers.
    #[cfg(feature = "daemon")]
    lines: Vec<crate::session_store::log::LogLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSessionMode {
    New,
    Continue,
    Resume(Uuid),
}

/// Where a Live Session's log stands.
enum LogState {
    /// No log is open: a new Session's is made by its first durable commit.
    Unopened,
    Open(SessionLog),
    /// The log could not be removed, or a file that is not this Session's is in its place: it is
    /// not ours to reopen, so every later write fails.
    Broken,
}

/// The Live Session: the one writer of a Session. A change is a `SessionDraft`, committed once;
/// the commit logs the draft's events, takes its in-memory changes and publishes the Session.
pub struct LiveSession {
    store: SessionStore,
    session: Session,
    published: watch::Sender<Session>,
    /// The Session's log: a stored Session's is opened at start, a new one's by its first
    /// durable commit.
    log: LogState,
    /// A barrier on whichever log is open now, shared with every `FlushHandle`.
    flusher: Arc<Mutex<Option<LogFlusher>>>,
    /// The writer's background failure, once, tagged with the generation and Session that own the
    /// failing log, so the loop can report a failure that followed an enqueued batch and ignore one
    /// an earlier Session's log left behind. Handed to each log this Live Session opens; reset on
    /// `/new`.
    write_failure: watch::Sender<Option<(u64, Uuid, String)>>,
    /// Orders the logs this Live Session opens, so a detached older writer's failure never stands
    /// in for a newer log's. Incremented on every open and on `/new`.
    log_generation: u64,
    /// Whether a failed log write has been published as an error: it is told once.
    write_failure_reported: bool,
    /// A child's settled request replies, shared with the coordinator that launched it. None for
    /// a root or bare Live Session.
    shared_replies: Option<SharedReplies>,
    /// The reply each request was given, so a retry gets it again. Built from the log on open,
    /// kept in memory after. It lives as long as the Live Session, across `/new`; after a restart
    /// only the reopened Session's ids are loaded, so an older id's `Accepted` seqs point into the
    /// previous Session's log. A `Rejected`-only commit on a root with no log is not written, and
    /// deleting a turnless root's log drops its lines, so after a reopen only what is on disk can
    /// be answered; a request that committed no event is known only to this process.
    requests: RequestIndex,
    /// The request being handled: its commits are held and written as one batch.
    open_request: Option<OpenRequest>,
    /// What followers of this Session are sent.
    #[cfg(feature = "daemon")]
    feed: attach::Feed,
}

impl std::fmt::Debug for LiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSession")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// Read-only access to the Session a `LiveSession` publishes. Held by the UI.
#[derive(Debug, Clone)]
pub struct SessionView(watch::Receiver<Session>);

impl SessionView {
    /// The latest published Session. An O(1) clone.
    pub fn observe(&self) -> Session {
        self.0.borrow().clone()
    }

    /// Resolves once a published Session satisfies `pred` (true), or once the `LiveSession`
    /// is gone without one doing so (false).
    pub async fn wait_for(&mut self, pred: impl FnMut(&Session) -> bool) -> bool {
        self.0.wait_for(pred).await.is_ok()
    }

    /// True once the owning `LiveSession` is gone.
    pub fn is_closed(&self) -> bool {
        self.0.has_changed().is_err()
    }
}

/// A barrier on a `LiveSession`'s log that outlives moving the `LiveSession` into a loop. It
/// follows whichever log is open, so it is not a `SessionView` and holding one never keeps
/// `closed()` from resolving.
#[doc(hidden)]
#[derive(Clone)]
pub struct FlushHandle {
    flusher: Arc<Mutex<Option<LogFlusher>>>,
}

impl FlushHandle {
    /// Returns once every commit so far is written and synced, or the error the writer hit.
    pub async fn flush(&self) -> Result<(), LogError> {
        let flusher = lock(&self.flusher).clone();
        let Some(flusher) = flusher else {
            return Ok(());
        };
        tokio::task::spawn_blocking(move || flusher.flush())
            .await
            .map_err(join_error)?
    }
}

/// A blocking task that did not finish: a panic is raised again here, a cancellation is an error.
fn join_error(error: tokio::task::JoinError) -> LogError {
    if error.is_panic() {
        std::panic::resume_unwind(error.into_panic());
    }
    LogError::Io(std::io::Error::other(error.to_string()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Error)]
pub enum LiveSessionError {
    #[error("failed to access session store: {0}")]
    Store(#[from] SessionStoreError),
    #[error("no stored session found for workspace root {}", workspace_root.display())]
    NoStoredSessionForWorkspaceRoot { workspace_root: PathBuf },
    /// Another Miso process has the Session open.
    #[error("Session {session_id} is open in another Miso process")]
    Locked { session_id: Uuid },
}

impl From<LogError> for LiveSessionError {
    /// `Locked` stays its own error; every other failure surfaces as today's store errors.
    fn from(error: LogError) -> Self {
        match error {
            LogError::Locked { session_id } => Self::Locked { session_id },
            other => Self::Store(other.into()),
        }
    }
}

/// What a startup resolved to, read from the record once: the Session to open and the Model ID
/// the Session was last saved with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupTarget {
    /// `None` for a new Session or a record saved before Model IDs were stored.
    pub model: Option<ModelId>,
    pub session: StartupSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupSession {
    New,
    Stored(Uuid),
}

impl LiveSession {
    /// Resolves what `mode` asks for. Continue becomes the latest Session of the handle's
    /// Workspace Root. Also returns the origin the Live Session keeps: the store's for a new
    /// Session, else the stored record's (a v4 record takes the handle's), so a Session resumed
    /// from another directory keeps where it began.
    pub fn validate_startup(
        store: &SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(SessionOrigin, StartupTarget), LiveSessionError> {
        let record = match mode {
            StartupSessionMode::New => {
                return Ok((
                    store.origin().clone(),
                    StartupTarget {
                        model: None,
                        session: StartupSession::New,
                    },
                ));
            }
            StartupSessionMode::Continue => store.latest()?.ok_or_else(|| {
                LiveSessionError::NoStoredSessionForWorkspaceRoot {
                    workspace_root: store.origin().workspace_root().to_path_buf(),
                }
            })?,
            StartupSessionMode::Resume(session_id) => store.read(session_id)?,
        };
        ensure_root(&record.session)?;
        Ok((
            record.origin.clone(),
            StartupTarget {
                model: stored_model(&record.session).cloned(),
                session: StartupSession::Stored(record.id()),
            },
        ))
    }

    /// Test support: `validate_startup` then `start`, for callers that hold a mode rather than
    /// a target. The store's origin is used as given.
    #[doc(hidden)]
    pub fn start_mode(
        store: SessionStore,
        mode: StartupSessionMode,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        let (_origin, target) = Self::validate_startup(&store, mode)?;
        Self::start(store, target.session)
    }

    /// Starts the Live Session `session` names. A stored Session's log is opened (and its lock
    /// taken) here, recovered, and the recovery committed before this returns; a new Session has
    /// no log until its first durable commit. The store's origin is the one every new log
    /// stamps, including after `/new`.
    pub fn start(
        store: SessionStore,
        session: StartupSession,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        match session {
            StartupSession::New => Ok(Self::with_log(store, None, Session::default())),
            StartupSession::Stored(session_id) => start_stored(store, session_id),
        }
    }

    /// Test support: starts a root Live Session holding `session` as built, with no recovery. It
    /// has no log until its first commit, whose `Created` then carries `session`.
    #[doc(hidden)]
    pub fn start_with_session(store: SessionStore, session: Session) -> (Self, SessionView) {
        Self::with_log(store, None, session)
    }

    /// Starts a child's Live Session and writes its `Created` log, waiting until it is on disk,
    /// before returning: the parent gets its receipt only after.
    pub fn start_child(
        store: SessionStore,
        session: Session,
    ) -> Result<(Self, SessionView), LiveSessionError> {
        let SessionKind::Delegated(metadata) = session.kind() else {
            return Err(SessionStoreError::Validation(
                "only a delegated Session starts as a child".into(),
            )
            .into());
        };
        let path = store.child_log_path(metadata.delegating_session_id, session.id());
        let (write_failure, _receiver) = watch::channel(None);
        let (mut log, existing) = SessionLog::open_writer_with_failure(
            &path,
            session.id(),
            store.origin(),
            write_failure.clone(),
            1,
        )?;
        if existing.is_some() {
            // A child's log is made here once; a second `Created` would corrupt it.
            return Err(LogError::Exists(path).into());
        }
        let first = created_event(&store, &session);
        let written = log.append(None, vec![first]).and_then(|_| log.flush());
        if let Err(error) = written {
            // A log left behind would be imported by a later resume as a child that never started.
            if let Err(delete_error) = log.delete() {
                tracing::warn!(%delete_error, "could not remove the log of a child that failed to start");
            }
            return Err(error.into());
        }
        Ok(Self::with_log_and_failure(
            store,
            Some(log),
            session,
            write_failure,
        ))
    }

    fn with_log(
        store: SessionStore,
        log: Option<SessionLog>,
        session: Session,
    ) -> (Self, SessionView) {
        let (write_failure, _receiver) = watch::channel(None);
        Self::with_log_and_failure(store, log, session, write_failure)
    }

    fn with_log_and_failure(
        store: SessionStore,
        log: Option<SessionLog>,
        session: Session,
        write_failure: watch::Sender<Option<(u64, Uuid, String)>>,
    ) -> (Self, SessionView) {
        let (published, receiver) = watch::channel(session.clone());
        let flusher = Arc::new(Mutex::new(log.as_ref().and_then(|log| log.flusher().ok())));
        // A log passed in here was opened at generation 1 (see `start_child` and `start_stored`);
        // a Live Session with no log starts at 0 and increments on its first open.
        let log_generation = u64::from(log.is_some());
        #[cfg(feature = "daemon")]
        let feed = attach::Feed::new(flusher.clone(), log.as_ref(), &session);
        (
            Self {
                store,
                session,
                published,
                log: log.map_or(LogState::Unopened, LogState::Open),
                flusher,
                write_failure,
                log_generation,
                write_failure_reported: false,
                shared_replies: None,
                requests: Arc::default(),
                open_request: None,
                #[cfg(feature = "daemon")]
                feed,
            },
            SessionView(receiver),
        )
    }

    /// The latest published Session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// A working copy of the current Session: decide steps on it, then `commit` it.
    pub(crate) fn draft(&self) -> SessionDraft {
        SessionDraft::new(self.session.clone())
    }

    /// Commits `draft`: sends its events to the log writer as one batch (the last line ends the
    /// commit), takes its in-memory changes, and publishes once, only if the Session changed. The
    /// draft must come from `draft()` with nothing committed since, else nothing is changed or
    /// written and the commit is `StaleDraft`. A write failure leaves the in-memory change in
    /// place and published; the error says the log did not take it.
    ///
    /// A log is created by its first durable commit, with `Created` as its first line. A root
    /// left with no turns and no Pending Restorations has no log, and a commit made only of
    /// `Rejected` on a root with no log is not written.
    pub(crate) fn commit(&mut self, draft: SessionDraft) -> Result<(), LogError> {
        if !draft.base().same(&self.session) {
            return Err(LogError::StaleDraft);
        }
        let (after, events, deltas) = draft.into_parts();
        let before = std::mem::replace(&mut self.session, after);
        let written = match &mut self.open_request {
            // Held for the request's one batch (see `finish_request`). Its deltas are never
            // logged, so followers get them now, as `stream` sends them.
            Some(open) => {
                if !events.is_empty() {
                    open.before.get_or_insert(before.clone());
                    open.events.extend(events);
                }
                #[cfg(feature = "daemon")]
                for held in &deltas {
                    self.broadcast_update(&held.update);
                }
                Ok(())
            }
            None => self.write(&before, None, events, deltas).map(|_| ()),
        };
        self.publish_if_changed(&before);
        written
    }

    /// Drafts a change with `f` and commits it with no request id: the path of the loop's own
    /// steps (see `commit_or_report`).
    pub(crate) fn change<R>(&mut self, f: impl FnOnce(&mut SessionDraft) -> R) -> R {
        let mut draft = self.draft();
        let result = f(&mut draft);
        self.commit_or_report(draft);
        result
    }

    /// Commits `draft` with no request id. A failed log write leaves the change in memory and
    /// published, is logged, and is published once as an error saying the Session is no longer
    /// being saved; the loop goes on.
    pub(crate) fn commit_or_report(&mut self, draft: SessionDraft) {
        if let Err(error) = self.commit(draft) {
            self.report_write_failure(&error);
        }
    }

    /// Test support: the open log, for its fault-injection hooks.
    #[cfg(test)]
    pub(crate) fn log_for_test(&self) -> &SessionLog {
        match &self.log {
            LogState::Open(log) => log,
            LogState::Unopened | LogState::Broken => panic!("the log is open"),
        }
    }

    /// Test support: makes `session` the published Session. Nothing is written, so it is for a
    /// Live Session whose log is not open yet: the first commit's `Created` then carries what
    /// was set here.
    #[cfg(test)]
    pub(crate) fn replace_session_for_test(&mut self, session: &Session) {
        let before = std::mem::replace(&mut self.session, session.clone());
        self.publish_if_changed(&before);
    }

    /// Test support: `replace_session_for_test` keeping this Live Session's live state, as the
    /// Agent does when it publishes a Session it holds.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&mut self, session: &Session) {
        let mut next = session.clone();
        *next.live_mut() = self.session.live().clone();
        self.replace_session_for_test(&next);
    }

    /// Test support: edits a copy of the published Session in place and publishes it, writing
    /// nothing.
    #[cfg(test)]
    pub(crate) fn edit_for_test<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R {
        let mut next = self.session.clone();
        let result = f(&mut next);
        self.replace_session_for_test(&next);
        result
    }

    /// Applies a streaming change and publishes it; nothing is written.
    pub(crate) fn stream(&mut self, delta: LiveDelta) -> Result<(), ApplyError> {
        let next = self.session.stream(&delta)?;
        let before = std::mem::replace(&mut self.session, next);
        #[cfg(feature = "daemon")]
        self.broadcast_update(&crate::agent::types::event::DraftUpdate::Delta(delta));
        self.publish_if_changed(&before);
        Ok(())
    }

    /// The open log, if there is one.
    fn log(&self) -> Option<&SessionLog> {
        match &self.log {
            LogState::Open(log) => Some(log),
            LogState::Unopened | LogState::Broken => None,
        }
    }

    /// Takes the open log, leaving the state `Unopened`. A `Broken` state stays broken.
    fn take_log(&mut self) -> Option<SessionLog> {
        match std::mem::replace(&mut self.log, LogState::Unopened) {
            LogState::Open(log) => Some(log),
            LogState::Unopened => None,
            LogState::Broken => {
                self.log = LogState::Broken;
                None
            }
        }
    }

    fn publish_if_changed(&self, before: &Session) {
        if !before.same(&self.session) {
            self.published.send_replace(self.session.clone());
            #[cfg(feature = "daemon")]
            self.sync_feed();
        }
    }

    /// Logs `events` as one batch and tells followers what the log took, with the draft's
    /// `deltas` between the lines they follow.
    fn write(
        &mut self,
        before: &Session,
        request_id: Option<RequestId>,
        events: Vec<SessionEvent>,
        deltas: Vec<DraftDelta>,
    ) -> Result<Written, LogError> {
        let written = self.append(before, request_id, events);
        #[cfg(feature = "daemon")]
        {
            let lines = written.as_ref().map_or(&[][..], |written| &written.lines);
            let created = written.as_ref().is_ok_and(|written| written.created);
            self.broadcast_batch(lines, created, deltas);
        }
        #[cfg(not(feature = "daemon"))]
        drop(deltas);
        written
    }

    fn append(
        &mut self,
        before: &Session,
        request_id: Option<RequestId>,
        events: Vec<SessionEvent>,
    ) -> Result<Written, LogError> {
        let nothing = |log: Option<&SessionLog>| {
            let next = log.map_or(1, SessionLog::next_seq);
            Written {
                own: next..=next - 1,
                #[cfg(feature = "daemon")]
                created: false,
                #[cfg(feature = "daemon")]
                lines: Vec::new(),
            }
        };
        if events.is_empty() {
            return Ok(nothing(self.log()));
        }
        if self.session.is_root_without_turns() {
            // A root with no turns has no log, as today's record: one that held turns keeps its
            // log only while Pending Restorations remain, and none is created for it.
            if self.session.pending_restorations().is_empty() {
                self.delete_log()?;
            }
            if self.log().is_none() {
                return Ok(nothing(None));
            }
        }
        if self.log().is_none()
            && events
                .iter()
                .all(|event| matches!(event, SessionEvent::Rejected { .. }))
        {
            return Ok(nothing(None));
        }
        let created = self.open_log()?.is_empty();
        let mut batch = Vec::with_capacity(events.len() + 1);
        if created {
            batch.push(created_event(&self.store, before));
        }
        batch.extend(events);
        let lines = self.open_log()?.append(request_id, batch)?;
        let batch =
            lines.first().map_or(1, |line| line.seq)..=lines.last().map_or(0, |line| line.seq);
        let own = if created {
            batch.start() + 1..=*batch.end()
        } else {
            batch.clone()
        };
        Ok(Written {
            own,
            #[cfg(feature = "daemon")]
            created,
            #[cfg(feature = "daemon")]
            lines,
        })
    }

    fn log_path(&self) -> PathBuf {
        match self.session.kind() {
            SessionKind::Delegated(metadata) => self
                .store
                .child_log_path(metadata.delegating_session_id, self.session.id()),
            SessionKind::Root { .. } => self.store.log_path(self.session.id()),
        }
    }

    /// The open log, opening (and locking) it on first use. That open is a new file: a few
    /// syscalls (directory, create, lock) and a thread spawn, with no fsync (the writer syncs the
    /// directory) and no wait on a lock nobody holds, so it is bounded and done in place rather
    /// than on the blocking pool.
    fn open_log(&mut self) -> Result<&mut SessionLog, LogError> {
        if matches!(self.log, LogState::Broken) {
            return Err(LogError::Poisoned);
        }
        if matches!(self.log, LogState::Unopened) {
            let path = self.log_path();
            self.log_generation += 1;
            let generation = self.log_generation;
            let (log, existing) = SessionLog::open_writer_with_failure(
                &path,
                self.session.id(),
                self.store.origin(),
                self.write_failure.clone(),
                generation,
            )?;
            if existing.is_some() {
                // This log is made here once; appending to a survivor would skip its `Created`.
                // The file is not ours to reopen, so later commits must not try again.
                self.log = LogState::Broken;
                return Err(LogError::Exists(path));
            }
            *lock(&self.flusher) = log.flusher().ok();
            self.log = LogState::Open(log);
        }
        match &mut self.log {
            LogState::Open(log) => Ok(log),
            LogState::Unopened | LogState::Broken => unreachable!("the log was just opened"),
        }
    }

    /// Removes the log file, if there is one, while this Live Session still holds its lock.
    fn delete_log(&mut self) -> Result<(), LogError> {
        *lock(&self.flusher) = None;
        match self.take_log() {
            Some(log) => {
                // Followers of the deleted log must attach again.
                #[cfg(feature = "daemon")]
                self.restart_followers();
                // A file that survives is not ours to reopen: the failure is final.
                log.delete().inspect_err(|_| self.log = LogState::Broken)
            }
            None => Ok(()),
        }
    }

    /// Resolves when every UI-held `SessionView` has been dropped.
    pub async fn closed(&self) {
        self.published.closed().await;
    }

    /// Waits until every commit so far is written and synced, off the runtime's threads.
    pub async fn flush(&self) -> Result<(), LogError> {
        self.flush_handle().flush().await
    }

    /// Flushes, then drops this Live Session on the blocking pool: the drop joins the writer
    /// and, in debug builds, replays the log, so a runtime thread never waits for it.
    pub(crate) async fn close(self) {
        if let Err(error) = self.flush().await {
            tracing::warn!(%error, "the session log did not flush on close");
        }
        if let Err(error) = tokio::task::spawn_blocking(move || drop(self)).await
            && error.is_panic()
        {
            std::panic::resume_unwind(error.into_panic());
        }
    }

    /// A barrier that outlives moving this `LiveSession` into a loop.
    #[doc(hidden)]
    pub fn flush_handle(&self) -> FlushHandle {
        FlushHandle {
            flusher: Arc::clone(&self.flusher),
        }
    }

    /// Syncs and releases the old log (its lock with it), then starts a fresh Session whose log
    /// is created by its first durable commit. What the open request committed belongs to the
    /// Session being left; its reply is delivered once the fresh Session is published.
    pub async fn begin_new_session(&mut self, settings: CallSettings) -> Session {
        let delivery = self.settle_request();
        *lock(&self.flusher) = None;
        let log = self.take_log();
        self.log = LogState::Unopened;
        if let Some(log) = log {
            let _ = tokio::task::spawn_blocking(move || close_log(log)).await;
        }
        // Only once the old log's writer has finished closing: a failure it reports while closing
        // belongs to the Session being left, so clearing first would let it land on the fresh one.
        self.write_failure_reported = false;
        self.log_generation += 1;
        self.write_failure.send_replace(None);
        // Followers of the log left behind must attach again.
        #[cfg(feature = "daemon")]
        self.restart_followers();
        let mut fresh = Session::with_settings(settings);
        let mut live = self.session.live().clone();
        live.reset_for_new_session();
        *fresh.live_mut() = live;
        let before = std::mem::replace(&mut self.session, fresh);
        self.publish_if_changed(&before);
        if let Some(delivery) = delivery {
            delivery();
        }
        self.session.clone()
    }

    /// Drops the acknowledged restorations from the Session they belong to. The live Session
    /// commits them; the UI may acknowledge a batch after `/new`, in which case the earlier
    /// Session's log is opened, appended to and closed. If another process holds that log
    /// (`Locked`), nothing is written and the restoration stays queued for redelivery.
    pub(crate) async fn acknowledge_restorations(
        &mut self,
        session_id: Uuid,
        turn_ids: &[TurnId],
    ) -> Result<(), LiveSessionError> {
        if self.session.id() == session_id {
            let mut draft = self.draft();
            draft.apply_certain_decider(|s| s.acknowledge_restorations(turn_ids));
            self.commit(draft)?;
            return Ok(());
        }
        let store = self.store.clone();
        let turn_ids = turn_ids.to_vec();
        tokio::task::spawn_blocking(move || {
            amend_log(&store, store.log_path(session_id), session_id, |session| {
                let mut draft = SessionDraft::new(session.clone());
                draft.apply_certain_decider(|s| s.acknowledge_restorations(&turn_ids));
                Ok(draft.events().to_vec())
            })
        })
        .await
        .map_err(join_error)?
    }

    pub fn store(&self) -> &SessionStore {
        &self.store
    }
}

impl Drop for LiveSession {
    /// Syncs and releases the log, so what was committed is on disk when this returns. Runs on
    /// shutdown, close and panic unwinding. Debug builds then replay the log and check it equals
    /// the Session that was last published.
    fn drop(&mut self) {
        if let Some(delivery) = self.settle_request() {
            delivery();
        }
        *lock(&self.flusher) = None;
        let Some(log) = self.take_log() else {
            return;
        };
        #[cfg(debug_assertions)]
        let path = log.path().to_path_buf();
        let synced = close_log(log);
        #[cfg(debug_assertions)]
        if synced && !std::thread::panicking() {
            self.assert_log_replays_to_published(&path);
        }
        #[cfg(not(debug_assertions))]
        let _ = synced;
    }
}

#[cfg(debug_assertions)]
impl LiveSession {
    /// Panics unless replaying the log at `path` gives the Session that was last published.
    fn assert_log_replays_to_published(&self, path: &std::path::Path) {
        match crate::session_store::log::replay_log(path) {
            Ok(Some(replayed)) => match (replayed.durable_value(), self.session.durable_value()) {
                (Ok(replayed), Ok(published)) => assert_eq!(
                    replayed, published,
                    "the session log does not replay to the published Session"
                ),
                (replayed, published) => panic!(
                    "a Session did not serialise for the replay check: replayed {:?}, published {:?}",
                    replayed.err(),
                    published.err()
                ),
            },
            Ok(None) => {}
            Err(error) => panic!("the session log does not replay: {error}"),
        }
    }
}

/// Syncs `log` and releases its lock; a log nothing was written to is removed instead. Returns
/// whether lines were written and reached the disk.
fn close_log(log: SessionLog) -> bool {
    if log.is_empty() {
        if let Err(error) = log.delete() {
            tracing::warn!(%error, "could not remove an empty session log");
        }
        return false;
    }
    match log.flush() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "the session log did not sync");
            false
        }
    }
}

/// `Created` for `session` as it is now: the first line of its log.
fn created_event(store: &SessionStore, session: &Session) -> SessionEvent {
    let session = session.logged_snapshot();
    SessionEvent::Created {
        id: session.id(),
        kind: session.kind().clone(),
        origin: store.origin().clone(),
        branch: store.project_branch().map(str::to_string),
        created_at: Utc::now(),
        session: Box::new(session),
    }
}

/// Opens a Session's log without a Live Session: replays it, appends the events `decide` returns
/// (deleting the log of a root left with nothing), syncs and releases it. A Session with no log
/// is left alone. `Locked` when another process holds the log.
fn amend_log(
    store: &SessionStore,
    path: PathBuf,
    session_id: Uuid,
    decide: impl FnOnce(&Session) -> Result<Vec<SessionEvent>, ApplyError>,
) -> Result<(), LiveSessionError> {
    if !path.exists() && !path.with_extension("json").exists() {
        return Ok(());
    }
    let (mut log, session) = SessionLog::open_writer(&path, session_id, store.origin())?;
    let Some(session) = session else {
        close_log(log);
        return Ok(());
    };
    let events = decide(&session).map_err(SessionStoreError::from)?;
    if events.is_empty() {
        close_log(log);
        return Ok(());
    }
    let mut draft = SessionDraft::new(session);
    draft
        .apply(events.clone())
        .map_err(SessionStoreError::from)?;
    let after = draft.session();
    if after.is_root_without_turns() && after.pending_restorations().is_empty() {
        log.delete()?;
        return Ok(());
    }
    log.append(None, events)?;
    log.flush()?;
    Ok(())
}

fn start_stored(
    store: SessionStore,
    session_id: Uuid,
) -> Result<(LiveSession, SessionView), LiveSessionError> {
    let path = store.log_path(session_id);
    let (write_failure, _receiver) = watch::channel(None);
    let (mut log, session) = SessionLog::open_writer_with_failure(
        &path,
        session_id,
        store.origin(),
        write_failure.clone(),
        1,
    )?;
    let Some(session) = session else {
        close_log(log);
        return Err(store.not_found(session_id).into());
    };
    ensure_root(&session)?;
    let logged_origin = log.origin().cloned();
    let mut draft = SessionDraft::new(session.clone());
    if logged_origin.as_ref() != Some(store.origin()) {
        // The Project Context replaced a Launch Directory that no longer exists (or the Session
        // was resumed from elsewhere with another origin): the log keeps the one it runs in.
        draft
            .apply([SessionEvent::SessionSet(SessionField::Origin(
                store.origin().clone(),
            ))])
            .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
    }
    recover_startup_session(&mut draft);
    // Children first: each one's outcome is in its own log before the root imports it.
    let settled = recover_children_in(&store, &mut draft)?;
    write_child_settlements(&store, session_id, settled)?;
    let requests = log.take_requests();
    let (mut live, view) =
        LiveSession::with_log_and_failure(store, Some(log), session, write_failure);
    *lock(&live.requests) = requests
        .into_iter()
        .map(|(id, reply)| (id, Known::Settled(reply)))
        .collect();
    live.commit(draft)?;
    Ok((live, view))
}

/// Settles each unsettled child of the root `draft` (Interrupted, its open turns settled first),
/// lists every child in the draft's live state and imports its result. Returns, per child settled
/// here, the events for that child's own log, which the caller writes before the draft's import
/// events.
fn recover_children_in(
    store: &SessionStore,
    draft: &mut SessionDraft,
) -> Result<Vec<(Uuid, Vec<SessionEvent>)>, LiveSessionError> {
    let mut records = store.children(draft.session().id())?;
    let mut settled = Vec::new();
    for record in &mut records {
        if record
            .session
            .delegation()
            .is_some_and(|metadata| !metadata.is_settled())
        {
            let mut child = SessionDraft::new(record.session.clone());
            child.apply_certain_decider(|s| s.recover_open_tool_response_turns());
            let incomplete_response = child
                .session()
                .turns()
                .iter()
                .rev()
                .find_map(|turn| {
                    turn.as_assistant()
                        .map(|assistant| assistant.response_text())
                })
                .unwrap_or_default();
            child
                .apply_decider(|s| {
                    s.settle_delegation(RunOutcome::Interrupted {
                        incomplete_response,
                    })
                })
                .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
            let (recovered, events, _) = child.into_parts();
            settled.push((recovered.id(), events));
            record.session = recovered;
        }
    }
    for record in &records {
        draft.live_mut().put_child(record.session.clone());
        draft.apply_certain_decider(|s| s.import_child_result(&record.session));
    }
    Ok(settled)
}

/// Appends each settled child's events to that child's own log, one at a time, and syncs them.
fn write_child_settlements(
    store: &SessionStore,
    root_id: Uuid,
    settled: Vec<(Uuid, Vec<SessionEvent>)>,
) -> Result<(), LiveSessionError> {
    for (child_id, events) in settled {
        amend_log(
            store,
            store.child_log_path(root_id, child_id),
            child_id,
            |_| Ok(events),
        )?;
    }
    Ok(())
}

/// The Model ID a root Session was last saved with; `None` for a new Session or a record saved
/// before Model IDs were stored.
pub fn stored_model(session: &Session) -> Option<&ModelId> {
    match session.kind() {
        SessionKind::Root { model, .. } => model.as_ref(),
        SessionKind::Delegated(_) => None,
    }
}

/// Applies a stored Model ID over `config`: a stored ID wins, otherwise the config is kept.
pub fn overlay_session_model(mut config: Config, stored: Option<&ModelId>) -> Config {
    if let Some(model) = stored.filter(|model| **model != config.model) {
        tracing::info!(from = %config.model, to = %model, "using the stored Model ID over the configured one");
        config.model = model.clone();
    }
    config
}

fn ensure_root(session: &Session) -> Result<(), LiveSessionError> {
    match session.kind() {
        SessionKind::Root { .. } => Ok(()),
        SessionKind::Delegated(_) => Err(SessionStoreError::Validation(
            "child Sessions are inspection-only and cannot be resumed or activated".into(),
        )
        .into()),
    }
}

/// The root's own recovery steps, decided onto `draft`.
fn recover_startup_session(draft: &mut SessionDraft) {
    draft.apply_certain_decider(|s| s.revert_child_results());
    draft.apply_certain_decider(|s| s.recover_submitting_user_turns());
    draft.apply_certain_decider(|s| s.recover_open_tool_response_turns());
    draft.apply_certain_decider(|s| s.recover_materializing_user_turns());
}

#[cfg(test)]
mod tests;

/// Test support: appends one settled user turn.
#[cfg(test)]
pub(crate) fn add_turn(draft: &mut SessionDraft, text: &str) {
    let id = draft
        .apply_decider(|s| s.create_pending_user_turn(crate::agent::types::UserMessage::new(text)))
        .unwrap();
    draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
    let selected = draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&selected))
        .unwrap();
}
