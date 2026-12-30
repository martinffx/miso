//! The Session Log: a Session's append-only, numbered sequence of Session Events, one JSON line
//! each in `<id>.jsonl`. `open_writer` locks and replays a log; `read_log` replays without a
//! lock; the writer thread appends committed batches in order.

// Test support exports `SessionLog`; without it nothing outside the crate reaches it.
#![cfg_attr(not(feature = "test-support"), allow(unreachable_pub))]

use super::{SessionStoreError, check_persistable, parse_record};
use chrono::{DateTime, Utc};
use miso_core::fs_private::{
    create_private_directory, flock_exclusive, holds_path, read_private_file, reject_symlink,
    repair_open_file, repair_private_directory,
};
use miso_core::project::SessionOrigin;
use miso_core::protocol::Reply;
use miso_core::types::event::{ApplyError, Rejection, SessionEvent, SessionField};
use miso_core::types::{Item, Session, TurnHeader, TurnStatus};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::RangeInclusive;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) use miso_core::protocol::RequestId;
pub(crate) use miso_core::session_log::{LogLine, Seq};

mod probe;
pub(super) use probe::{ListingProbe, probe_log};

/// A failed Session Log operation.
#[derive(Debug, Error)]
pub enum LogError {
    #[error("session log I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("Session {session_id} is open in another Miso process")]
    Locked { session_id: Uuid },
    #[error("session log line {line} is corrupt: {reason}")]
    Corrupt { line: usize, reason: String },
    #[error("session log has a gap: expected seq {expected}, found {found}")]
    Gap { expected: Seq, found: Seq },
    #[error("session log replay failed: {0}")]
    Apply(#[from] ApplyError),
    #[error("session import failed: {0}")]
    Import(#[from] SessionStoreError),
    #[error("an earlier write to the session log failed")]
    Poisoned,
    /// The Session's changes never reached a log: its log failed to open, or was left broken.
    #[error("the Session's changes were never saved to its log")]
    Unsaved,
    #[error("a draft was committed after the Session changed since it was made")]
    StaleDraft,
    #[error("a session log already exists at {}", .0.display())]
    Exists(PathBuf),
}

/// What `parse_contents` needs of a line: its position and whether it ends a commit. A full
/// `LogLine` is one; so is the cheaper line a listing reads.
trait Numbered {
    fn seq(&self) -> Seq;
    fn ends_commit(&self) -> bool;
}

impl Numbered for LogLine {
    fn seq(&self) -> Seq {
        self.seq
    }

    fn ends_commit(&self) -> bool {
        self.end
    }
}

/// What a log holds up to the end of its last complete commit.
struct Contents<L = LogLine> {
    lines: Vec<L>,
    /// Byte length of the complete commits; anything after is a torn line or an unfinished commit.
    complete_len: u64,
    /// Whether bytes follow `complete_len`.
    torn: bool,
}

fn parse_contents<L: serde::de::DeserializeOwned + Numbered>(
    bytes: &[u8],
) -> Result<Contents<L>, LogError> {
    let mut lines = Vec::new();
    let mut offset = 0;
    let mut commit_lines = 0;
    let mut commit_len = 0;
    while let Some(end) = bytes[offset..].iter().position(|&byte| byte == b'\n') {
        let number = lines.len() + 1;
        let line: L = serde_json::from_slice(&bytes[offset..offset + end]).map_err(|error| {
            LogError::Corrupt {
                line: number,
                reason: error.to_string(),
            }
        })?;
        let expected = number as Seq;
        if line.seq() != expected {
            return Err(LogError::Gap {
                expected,
                found: line.seq(),
            });
        }
        let ends_commit = line.ends_commit();
        lines.push(line);
        offset += end + 1;
        if ends_commit {
            commit_lines = lines.len();
            commit_len = offset;
        }
    }
    // Lines after the last `end` belong to a commit that never finished.
    lines.truncate(commit_lines);
    Ok(Contents {
        lines,
        complete_len: commit_len as u64,
        torn: commit_len < bytes.len(),
    })
}

/// Folds lines into the Session they describe; `None` for an empty log. The first event, and only
/// the first, must be `Created`. Each event is checked as it folds; the Session is validated once
/// at the end.
pub(super) fn replay(lines: &[LogLine]) -> Result<Option<Session>, LogError> {
    let mut session: Option<Session> = None;
    for (index, line) in lines.iter().enumerate() {
        let next = match (&session, &line.event) {
            (None, SessionEvent::Created { .. }) => Session::default().fold(&line.event)?,
            (None, _) => {
                return Err(LogError::Corrupt {
                    line: index + 1,
                    reason: "the first event must be Created".to_string(),
                });
            }
            (Some(_), SessionEvent::Created { .. }) => {
                return Err(LogError::Corrupt {
                    line: index + 1,
                    reason: "Created is only valid as the first event".to_string(),
                });
            }
            (Some(held), event) => held.fold(event)?,
        };
        session = Some(next);
    }
    if let Some(session) = &session {
        session.validate_folded()?;
    }
    Ok(session)
}

/// Where the Session the lines describe runs now: the latest `SessionSet(Origin)`, else the origin
/// `Created` logged. `None` for no lines.
pub(super) fn latest_origin(lines: &[LogLine]) -> Option<&SessionOrigin> {
    lines
        .iter()
        .rev()
        .find_map(|line| match &line.event {
            SessionEvent::SessionSet(SessionField::Origin(origin)) => Some(origin),
            _ => None,
        })
        .or_else(|| match lines.first().map(|line| &line.event) {
            Some(SessionEvent::Created { origin, .. }) => Some(origin),
            _ => None,
        })
}

/// Reads and replays a log without taking its lock, ignoring an incomplete last line or
/// unfinished last commit. It serves
/// readers while a writer is live.
pub fn read_log(path: &Path) -> Result<Vec<LogLine>, LogError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(parse_contents(&bytes)?.lines)
}

/// The `Created` event of the Session `record` holds.
fn created_from_record(record: super::StoredSession) -> SessionEvent {
    SessionEvent::Created {
        id: record.id(),
        kind: record.session.kind().clone(),
        origin: record.origin,
        branch: record.branch,
        created_at: record.created_at,
        session: Box::new(record.session),
    }
}

/// Writes the one-line `Created` log for the v4/v5 record at `json` into the empty, locked
/// `file`, syncs it and its directory, then removes the record. Returns the bytes written.
fn import_record(
    json: &Path,
    file: &mut File,
    session_id: Uuid,
    handle_origin: &SessionOrigin,
    seam: &Seam,
    log_path: &Path,
) -> Result<Vec<u8>, LogError> {
    let record = parse_record(&read_private_file(json)?, handle_origin)?.ensure_id(session_id)?;
    check_persistable(&record)?;
    let at = record.updated_at;
    let line = LogLine {
        seq: 1,
        at,
        request_id: None,
        end: true,
        event: created_from_record(record),
    };
    let mut bytes = serde_json::to_vec(&line).map_err(io::Error::from)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    seam.sync(file)?;
    if let Some(parent) = log_path.parent() {
        // The log must be durable before the record goes; a directory sync failure is only logged.
        if let Err(error) = File::open(parent).and_then(|dir| seam.sync(&dir)) {
            tracing::warn!(%error, "could not sync the session directory");
        }
    }
    std::fs::remove_file(json)?;
    Ok(bytes)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static FAIL_NEXT_WRITE_ON_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test support: the next log this thread opens fails its first write, for code that opens a log
/// and writes to it before returning it.
#[cfg(test)]
pub(crate) fn fail_next_write_on_open_for_test() {
    FAIL_NEXT_WRITE_ON_OPEN.with(|flag| flag.set(true));
}

/// Test support: the seam each armed directory's next log writes through, by directory.
#[cfg(any(test, feature = "test-support"))]
static NEXT_OPENED_SEAMS: std::sync::Mutex<Vec<(PathBuf, Arc<Seam>)>> =
    std::sync::Mutex::new(Vec::new());

/// Test support: a handle on the seam of the first log opened after this whose path is under
/// `dir`, whichever thread opens it, for a test that cannot hold the log when a Server opens it on
/// its own. Scoped to `dir` so other tests' logs, in directories of their own, never take it. Arm
/// it as any `WriterFaults`.
#[cfg(any(test, feature = "test-support"))]
pub fn writer_faults_for_next_opened_log_under(dir: &Path) -> WriterFaults {
    let seam = Arc::new(Seam::default());
    NEXT_OPENED_SEAMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((dir.to_path_buf(), seam.clone()));
    WriterFaults(seam)
}

/// The seam armed for `path`, if any, taken so only the first log opened there gets it.
#[cfg(any(test, feature = "test-support"))]
fn armed_seam_for(path: &Path) -> Option<Arc<Seam>> {
    let mut armed = NEXT_OPENED_SEAMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = armed.iter().position(|(dir, _)| path.starts_with(dir))?;
    Some(armed.remove(index).1)
}

/// Test seam: counts fsyncs and injects a write error.
#[derive(Default)]
struct Seam {
    #[cfg(any(test, feature = "test-support"))]
    syncs: std::sync::atomic::AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    dir_syncs: std::sync::atomic::AtomicUsize,
    #[cfg(any(test, feature = "test-support"))]
    fail_next_write: AtomicBool,
    /// Writes to let through before an armed `fail_next_write` fires.
    #[cfg(any(test, feature = "test-support"))]
    writes_before_failure: std::sync::atomic::AtomicUsize,
    /// While set, the writer waits before it handles what it received, so a test can queue
    /// several messages into one drain cycle.
    #[cfg(any(test, feature = "test-support"))]
    paused: AtomicBool,
    /// The next serialisation of a batch fails.
    #[cfg(any(test, feature = "test-support"))]
    fail_next_serialize: AtomicBool,
}

impl Seam {
    fn sync(&self, file: &File) -> io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        self.syncs.fetch_add(1, Ordering::SeqCst);
        file.sync_all()
    }

    fn sync_dir(&self, dir: &File) -> io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        self.dir_syncs.fetch_add(1, Ordering::SeqCst);
        dir.sync_all()
    }
}

enum Message {
    /// The serialized lines of one commit, and whether they must reach the disk before an ack.
    Batch { bytes: Vec<u8>, sync: bool },
    /// A barrier: acked with whether every batch before it was written and synced.
    Flush(SyncSender<bool>),
    /// Drain what is queued, sync and exit, even while a `LogFlusher` still holds a sender.
    Stop,
    /// Exit at once with no sync: the file is about to be removed.
    Discard,
}

/// A barrier queued on a log's writer: waits for the ack of everything queued before it.
pub(crate) struct FlushAck(Receiver<bool>);

impl FlushAck {
    /// Returns once every batch before the barrier is written and synced, or `Poisoned` if any
    /// was not. Blocks: from async code call it on the blocking pool.
    pub(crate) fn wait(self) -> Result<(), LogError> {
        match self.0.recv() {
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => Err(LogError::Poisoned),
        }
    }
}

/// A clonable barrier on a log's writer. It outlives the `SessionLog` that made it: once the
/// writer is gone a flush reports `Poisoned`.
#[derive(Clone)]
pub(crate) struct LogFlusher(Sender<Message>);

impl LogFlusher {
    /// Queues a barrier behind every batch sent so far, and ahead of whatever is sent next
    /// (including `Stop` and `Discard`). Does not block.
    pub(crate) fn begin_flush(&self) -> Result<FlushAck, LogError> {
        let (ack, acked) = sync_channel(1);
        self.0
            .send(Message::Flush(ack))
            .map_err(|_| LogError::Poisoned)?;
        Ok(FlushAck(acked))
    }

    /// Returns once every earlier batch is written and synced. Blocks: from async code call it
    /// on the blocking pool.
    pub(crate) fn flush(&self) -> Result<(), LogError> {
        self.begin_flush()?.wait()
    }
}

/// Test support: lets the writer go on when dropped.
#[cfg(any(test, feature = "test-support"))]
pub struct WriterPause(Arc<Seam>);

#[cfg(any(test, feature = "test-support"))]
impl Drop for WriterPause {
    fn drop(&mut self) {
        self.0.paused.store(false, Ordering::SeqCst);
    }
}

/// Test support: a clonable handle on a log's writer seam, so a test can arm a failure after the
/// `SessionLog` has been moved into a running loop.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone)]
pub struct WriterFaults(Arc<Seam>);

#[cfg(any(test, feature = "test-support"))]
impl WriterFaults {
    /// The writer fails the write after the next `passing` writes.
    pub fn fail_write_after(&self, passing: usize) {
        self.0
            .writes_before_failure
            .store(passing, Ordering::SeqCst);
        self.0.fail_next_write.store(true, Ordering::SeqCst);
    }

    /// Holds the writer from handling anything it receives until the returned guard is dropped,
    /// as `SessionLog::pause_writer_for_test` does for a log the test itself holds. Lets a test
    /// arm a failure and still watch the Session as if the writes had landed.
    pub fn pause(&self) -> WriterPause {
        self.0.paused.store(true, Ordering::SeqCst);
        WriterPause(self.0.clone())
    }
}

/// The writer's handle to a locked log. The lock lives as long as this value.
pub struct SessionLog {
    path: PathBuf,
    /// Holds the `flock`; the writer thread writes through a duplicate of the same open file.
    _lock: File,
    sender: Option<Sender<Message>>,
    thread: Option<JoinHandle<()>>,
    poisoned: Arc<AtomicBool>,
    next_seq: Seq,
    /// Where the log says the Session runs, as of open; `None` for a log with no lines.
    origin: Option<SessionOrigin>,
    /// The replies the log's request ids answer, as of open; taken once by the Live Session.
    requests: HashMap<RequestId, Reply>,
    /// Read by tests only.
    #[cfg(any(test, feature = "test-support"))]
    seam: Arc<Seam>,
}

impl SessionLog {
    /// Locks the log at `path` (creating it empty if absent), truncates a torn last line or unfinished last commit, replays
    /// it, and starts the writer thread. The Session is `None` for a log with no lines. A log that
    /// does not exist yet is first imported from a v4/v5 `<id>.json` beside it, if there is one;
    /// a v4 file takes `handle_origin`.
    pub fn open_writer(
        path: &Path,
        session_id: Uuid,
        handle_origin: &SessionOrigin,
    ) -> Result<(Self, Option<Session>), LogError> {
        let (failure, _receiver) = watch::channel(None);
        Self::open_writer_with_failure(path, session_id, handle_origin, failure, 0)
    }

    /// `open_writer`, reporting a background write or sync failure on `failure`, tagged with the
    /// generation and Session that own this log. The Live Session keeps the matching receiver so
    /// its loop can surface a failure that follows an enqueued batch, which no commit can observe
    /// synchronously, and can ignore a failure from a log an earlier Session left behind.
    /// `generation` orders writers that share the channel: a newer writer's failure replaces an
    /// older unread one, and an older writer never overwrites a newer failure.
    pub(crate) fn open_writer_with_failure(
        path: &Path,
        session_id: Uuid,
        handle_origin: &SessionOrigin,
        failure: watch::Sender<Option<(u64, Uuid, String)>>,
        generation: u64,
    ) -> Result<(Self, Option<Session>), LogError> {
        if let Some(parent) = path.parent() {
            create_private_directory(parent)?;
            repair_private_directory(parent)?;
        }
        reject_symlink(path)?;
        let (mut file, existed) = lock_log(path, session_id)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let mut contents = parse_contents(&bytes)?;
        #[cfg(any(test, feature = "test-support"))]
        let seam = armed_seam_for(path).unwrap_or_default();
        #[cfg(not(any(test, feature = "test-support")))]
        let seam = Arc::new(Seam::default());
        #[cfg(any(test, feature = "test-support"))]
        if FAIL_NEXT_WRITE_ON_OPEN.with(|flag| flag.replace(false)) {
            seam.fail_next_write.store(true, Ordering::SeqCst);
        }
        let json = path.with_extension("json");
        let mut imported = false;
        if !contents.lines.is_empty() && json.exists() {
            // The log is the record of truth; a leftover `.json` would only be imported again
            // if the log were ever lost.
            tracing::warn!(path = %json.display(), "removing a stale session record beside its log");
            if let Err(error) = std::fs::remove_file(&json) {
                tracing::warn!(%error, "could not remove the stale session record");
            }
        }
        if contents.lines.is_empty() && json.exists() {
            // Nothing complete is in the log: drop any torn bytes so the import starts at 0.
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            contents.torn = false;
            match import_record(&json, &mut file, session_id, handle_origin, &seam, path) {
                Ok(line_bytes) => {
                    contents = parse_contents(&line_bytes)?;
                    imported = true;
                }
                Err(error) => {
                    if !existed {
                        let _ = std::fs::remove_file(path);
                    }
                    return Err(error);
                }
            }
        }
        if contents.torn {
            tracing::warn!(
                path = %path.display(),
                dropped = bytes.len() as u64 - contents.complete_len,
                "truncating a torn last line or unfinished commit of the session log"
            );
            file.set_len(contents.complete_len)?;
        }
        file.seek(SeekFrom::Start(contents.complete_len))?;
        let session = replay(&contents.lines)?;

        let poisoned = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = channel();
        let writer = Writer {
            file: file.try_clone()?,
            good_offset: contents.complete_len,
            poisoned: poisoned.clone(),
            failure,
            session_id,
            generation,
            seam: seam.clone(),
            // A log created here has its directory entry synced by the writer before its first
            // batch, off the caller's thread; an import synced it already.
            sync_dir: (!existed && !imported)
                .then(|| path.parent().map(Path::to_path_buf))
                .flatten(),
        };
        let thread = std::thread::Builder::new()
            .name("session-log-writer".into())
            .spawn(move || writer.run(receiver))?;
        let log = Self {
            path: path.to_path_buf(),
            _lock: file,
            sender: Some(sender),
            thread: Some(thread),
            poisoned,
            next_seq: contents.lines.len() as Seq + 1,
            origin: latest_origin(&contents.lines).cloned(),
            requests: request_replies(&contents.lines),
            #[cfg(any(test, feature = "test-support"))]
            seam,
        };
        Ok((log, session))
    }

    /// Hands one commit to the writer: one line per event, numbered after the last, sharing
    /// `request_id`. Returns the lines it numbered. Fails `Poisoned` once any write has failed.
    pub(crate) fn append(
        &mut self,
        request_id: Option<RequestId>,
        events: Vec<SessionEvent>,
    ) -> Result<Vec<LogLine>, LogError> {
        self.append_at(Utc::now(), request_id, events)
    }

    /// `append` with the time the lines are stamped with, for seeding.
    fn append_at(
        &mut self,
        at: DateTime<Utc>,
        request_id: Option<RequestId>,
        events: Vec<SessionEvent>,
    ) -> Result<Vec<LogLine>, LogError> {
        if self.poisoned.load(Ordering::SeqCst) {
            return Err(LogError::Poisoned);
        }
        let first = self.next_seq;
        let sync = events.iter().any(is_settling);
        let count = events.len() as Seq;
        let lines: Vec<LogLine> = events
            .into_iter()
            .enumerate()
            .map(|(offset, event)| LogLine {
                seq: first + offset as Seq,
                at,
                request_id,
                end: offset as Seq + 1 == count,
                event,
            })
            .collect();
        if lines.is_empty() {
            return Ok(lines);
        }
        let bytes = match self.serialize(&lines) {
            Ok(bytes) => bytes,
            Err(error) => {
                // The batch is lost and later ones would leave a gap: the failure is final.
                self.poisoned.store(true, Ordering::SeqCst);
                return Err(error.into());
            }
        };
        self.sender
            .as_ref()
            .ok_or(LogError::Poisoned)?
            .send(Message::Batch { bytes, sync })
            .map_err(|_| LogError::Poisoned)?;
        self.next_seq += count;
        Ok(lines)
    }

    fn serialize(&self, lines: &[LogLine]) -> io::Result<Vec<u8>> {
        #[cfg(any(test, feature = "test-support"))]
        if self.seam.fail_next_serialize.swap(false, Ordering::SeqCst) {
            return Err(io::Error::other("injected serialisation failure"));
        }
        let mut bytes = Vec::new();
        for line in lines {
            serde_json::to_writer(&mut bytes, line).map_err(io::Error::from)?;
            bytes.push(b'\n');
        }
        Ok(bytes)
    }

    /// Returns once every earlier batch is written and synced. Blocks on the writer thread: from
    /// async code use `flusher` on the blocking pool.
    pub(crate) fn flush(&self) -> Result<(), LogError> {
        self.flusher()?.flush()
    }

    /// A barrier on this log's writer that can be held and called without the log.
    pub(crate) fn flusher(&self) -> Result<LogFlusher, LogError> {
        self.sender
            .clone()
            .map(LogFlusher)
            .ok_or(LogError::Poisoned)
    }

    /// Whether nothing has been appended: a log that is still empty is removed by whoever
    /// opened it, not left behind.
    pub(crate) fn is_empty(&self) -> bool {
        self.next_seq == 1
    }

    /// The seq the next appended line takes.
    pub(crate) fn next_seq(&self) -> Seq {
        self.next_seq
    }

    /// The reply each request id in the log was given, so a retry after a reopen is answered. The
    /// range leaves out the `Created` line. Taken once: the Live Session keeps the index.
    pub(crate) fn take_requests(&mut self) -> HashMap<RequestId, Reply> {
        std::mem::take(&mut self.requests)
    }

    /// Test support: the writer fails the write after the next `passing` writes.
    #[cfg(test)]
    pub(crate) fn fail_write_after_for_test(&self, passing: usize) {
        self.seam
            .writes_before_failure
            .store(passing, Ordering::SeqCst);
        self.seam.fail_next_write.store(true, Ordering::SeqCst);
    }

    /// Test support: the writer holds what it receives until the returned guard is dropped.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_writer_for_test(&self) -> WriterPause {
        self.seam.paused.store(true, Ordering::SeqCst);
        WriterPause(self.seam.clone())
    }

    /// Test support: a clonable handle on this log's writer seam, for a test that must inject a
    /// failure after the log has moved into a running loop.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn writer_faults_for_test(&self) -> WriterFaults {
        WriterFaults(self.seam.clone())
    }

    /// Test support: the next batch fails to serialise.
    #[cfg(test)]
    pub(crate) fn fail_next_serialize_for_test(&self) {
        self.seam.fail_next_serialize.store(true, Ordering::SeqCst);
    }

    /// Where the log said the Session runs when it was opened.
    pub(crate) fn origin(&self) -> Option<&SessionOrigin> {
        self.origin.as_ref()
    }

    /// The file's path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Removes the log file while this handle still holds its lock. The writer is told to exit
    /// without a final sync and is not joined: the file is going, so there is nothing to wait for
    /// and a runtime thread never blocks on the writer. The writer ends on its own and closes its
    /// duplicate of the file.
    pub(crate) fn delete(mut self) -> Result<(), LogError> {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Message::Discard);
        }
        self.thread = None;
        std::fs::remove_file(&self.path)?;
        Ok(())
    }

    /// Lets the writer drain, sync and exit.
    fn stop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Message::Stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SessionLog {
    fn drop(&mut self) {
        // `lock` closes after the writer's duplicate, which releases the flock.
        self.stop();
    }
}

/// Opens `path` (creating it if absent) and takes its exclusive lock, returning the file and
/// whether it existed. A lock on a file that was unlinked or replaced while we waited guards
/// nothing, so the open is retried once, then reported `Locked`.
fn lock_log(path: &Path, session_id: Uuid) -> Result<(File, bool), LogError> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW);
    for _ in 0..2 {
        // Only `create_new` says for certain whether this open made the file.
        let (file, existed) = match options.clone().create_new(true).open(path) {
            Ok(file) => (file, false),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                match options.open(path) {
                    Ok(file) => (file, true),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error.into()),
        };
        if let Err(error) = flock_exclusive(&file) {
            return Err(if error.kind() == io::ErrorKind::WouldBlock {
                LogError::Locked { session_id }
            } else {
                error.into()
            });
        }
        if holds_path(&file, path)? {
            repair_open_file(&file)?;
            return Ok((file, existed));
        }
    }
    Err(LogError::Locked { session_id })
}

/// A batch is synced when it carries a terminal turn status or a settled tool call.
fn is_settling(event: &SessionEvent) -> bool {
    match event {
        SessionEvent::TurnUpserted {
            turn: TurnHeader::Assistant(turn),
            ..
        } => matches!(
            turn.status(),
            TurnStatus::Finalized | TurnStatus::Interrupted
        ),
        SessionEvent::ItemUpserted { item, .. } => {
            matches!(&**item, Item::Tool(tool) if !tool.status().is_open())
        }
        _ => false,
    }
}

/// The writer thread's state.
struct Writer {
    file: File,
    /// End of the last commit written completely.
    good_offset: u64,
    poisoned: Arc<AtomicBool>,
    /// Told once when the log is poisoned, so the Live Session can surface a failure that no
    /// commit observed. Tagged with the log's generation and the Session that owns it, since the
    /// receiver outlives a deleted log.
    failure: watch::Sender<Option<(u64, Uuid, String)>>,
    /// The Session this log belongs to, carried into the failure notification.
    session_id: Uuid,
    /// Orders this writer against every other writer sharing `failure`: a newer generation
    /// replaces an older unread failure, never the reverse.
    generation: u64,
    seam: Arc<Seam>,
    /// The directory to sync before the first batch: the log's file was created by this open.
    sync_dir: Option<PathBuf>,
}

impl Writer {
    fn run(mut self, receiver: Receiver<Message>) {
        if let Some(dir) = self.sync_dir.take()
            && let Err(error) = File::open(&dir).and_then(|dir| self.seam.sync_dir(&dir))
        {
            tracing::warn!(%error, "could not sync the session directory");
        }
        let mut unsynced = false;
        while let Ok(first) = receiver.recv() {
            #[cfg(any(test, feature = "test-support"))]
            while self.seam.paused.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let mut sync_due = false;
            let mut stopping = false;
            let mut discarding = false;
            let mut acks = Vec::new();
            let mut next = Some(first);
            // Everything already queued is written before one fsync covers it.
            while let Some(message) = next.take().or_else(|| receiver.try_recv().ok()) {
                match message {
                    Message::Batch { bytes, sync } => {
                        if self.poisoned.load(Ordering::SeqCst) {
                            continue;
                        }
                        match self.write(&bytes) {
                            Ok(()) => {
                                unsynced = true;
                                sync_due |= sync;
                            }
                            Err(error) => self.poison(&error),
                        }
                    }
                    // A barrier covers what came before it: healthy now says whether all of it was
                    // written, and the sync below says whether it reached the disk.
                    Message::Flush(ack) => {
                        acks.push((ack, !self.poisoned.load(Ordering::SeqCst)));
                    }
                    Message::Stop => stopping = true,
                    Message::Discard => discarding = true,
                }
                if discarding {
                    // The file is going; what was written before each barrier is as good as it gets.
                    for (ack, healthy) in acks {
                        let _ = ack.send(healthy);
                    }
                    return;
                }
            }
            // After a failed write the log is cut back to its last good line, which the barriers
            // before the failure still need synced.
            let mut synced = true;
            if unsynced && (sync_due || !acks.is_empty()) {
                match self.seam.sync(&self.file) {
                    Ok(()) => unsynced = false,
                    Err(error) => {
                        synced = false;
                        self.poison(&error);
                    }
                }
            }
            for (ack, healthy) in acks {
                let _ = ack.send(healthy && synced);
            }
            if stopping {
                break;
            }
        }
        if unsynced && !self.poisoned.load(Ordering::SeqCst) {
            let _ = self.seam.sync(&self.file);
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if self.seam.fail_next_write.load(Ordering::SeqCst)
            && self
                .seam
                .writes_before_failure
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_err()
            && self.seam.fail_next_write.swap(false, Ordering::SeqCst)
        {
            self.file.write_all(&bytes[..bytes.len() / 2])?;
            return Err(io::Error::other("injected write failure"));
        }
        self.file.write_all(bytes)?;
        self.good_offset += bytes.len() as u64;
        Ok(())
    }

    /// Drops any torn bytes so the log ends at its last good line, then refuses later writes.
    fn poison(&mut self, error: &io::Error) {
        tracing::error!(%error, "writing the session log failed; the log is poisoned");
        let restored = self.file.set_len(self.good_offset).and_then(|()| {
            self.file
                .seek(SeekFrom::Start(self.good_offset))
                .map(|_| ())
        });
        if let Err(error) = restored {
            tracing::error!(%error, "could not truncate the session log to its last good line");
        }
        // Publish only when this writer is newer than whatever failure is already in the slot:
        // a stale writer must not stand in for, or overwrite, a newer Session's failure.
        let generation = self.generation;
        let session_id = self.session_id;
        let message = error.to_string();
        self.failure.send_if_modified(|slot| {
            if matches!(slot, Some((stored, _, _)) if *stored >= generation) {
                return false;
            }
            *slot = Some((generation, session_id, message.clone()));
            true
        });
        self.poisoned.store(true, Ordering::SeqCst);
    }
}

/// What each request id in `lines` was answered: `Rejected` when its commit holds a `Rejected`
/// event, otherwise `Accepted` over its own lines (a `Created` line is not part of the request).
pub(super) fn request_replies(lines: &[LogLine]) -> HashMap<RequestId, Reply> {
    let mut own: HashMap<RequestId, RangeInclusive<Seq>> = HashMap::new();
    let mut rejected: HashMap<RequestId, Rejection> = HashMap::new();
    for line in lines {
        let Some(id) = line.request_id else { continue };
        match &line.event {
            SessionEvent::Created { .. } => {}
            event => {
                if let SessionEvent::Rejected { reason } = event {
                    // The first rejection wins, as in memory.
                    rejected.entry(id).or_insert_with(|| reason.clone());
                }
                let first = own.get(&id).map_or(line.seq, |seqs| *seqs.start());
                own.insert(id, first..=line.seq);
            }
        }
    }
    own.into_iter()
        .map(|(id, seqs)| {
            let reply = match rejected.remove(&id) {
                Some(reason) => Reply::Rejected { reason },
                None => Reply::Accepted {
                    seqs,
                    outcome: None,
                },
            };
            (id, reply)
        })
        .collect()
}

/// Reads and replays the log at `path` without its lock; `None` for a log with no lines.
#[cfg(any(debug_assertions, test, feature = "test-support"))]
pub fn replay_log(path: &Path) -> Result<Option<Session>, LogError> {
    replay(&read_log(path)?)
}

/// Test support: stores `session` as a one-line `Created` log in `store`, the way a first commit
/// does, with the store's origin and branch.
#[cfg(any(test, feature = "test-support"))]
pub fn seed_log(store: &super::SessionStore, session: &Session) {
    seed_record(
        store,
        &super::StoredSession::new(
            store.origin().clone(),
            store.project_branch().map(str::to_string),
            Utc::now(),
            Utc::now(),
            session.clone(),
        ),
    );
}

/// Test support: `seed_log` with the origin, branch and times of `record`; the line is stamped
/// with `record.updated_at`, which is what `--continue` orders by.
#[cfg(any(test, feature = "test-support"))]
pub fn seed_record(store: &super::SessionStore, record: &super::StoredSession) {
    use miso_core::types::SessionKind;
    let session = &record.session;
    let log_path = match session.kind() {
        SessionKind::Delegated(metadata) => {
            store.child_log_path(metadata.delegating_session_id, session.id())
        }
        SessionKind::Root { .. } => store.log_path(session.id()),
    };
    let (mut log, _) = SessionLog::open_writer(&log_path, session.id(), store.origin())
        .expect("seed_log opens the log");
    let created = created_from_record(record.clone());
    log.append_at(record.updated_at, None, vec![created])
        .expect("seed_log appends");
    log.flush().expect("seed_log flushes");
}

#[cfg(test)]
#[path = "log_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "log_usage_tests.rs"]
mod usage_tests;

#[cfg(test)]
#[path = "log_review_tests.rs"]
mod review_tests;
