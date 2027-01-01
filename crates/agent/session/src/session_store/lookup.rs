//! Finding Sessions in their logs: `--continue`, resume and child listing read `<id>.jsonl` files
//! through `read_log`, never taking a writer's lock. A v4/v5 `<id>.json` with no log beside it is
//! still found and read as a record; opening it for writing imports it (`SessionLog::open_writer`).

use super::log::{
    LastAssignment, ListingProbe, LogError, LogLine, RequestId, Seq, last_assignment,
    latest_origin, probe_log, read_log, replay, request_replies,
};
use super::{
    FormatProbe, RawV5Record, SessionFormat, SessionStore, SessionStoreError, StoredSession,
    check_persistable, into_record, parse_record, repair_private_directory, repair_private_file,
};
use miso_core::fs_private::read_private_file;
use miso_core::project::SessionOrigin;
use miso_core::protocol::Reply;
use miso_core::session_log::ListedSession;
use miso_core::types::event::{ApplyError, SessionEvent};
use miso_core::types::{Session, SessionKind, Turn};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

impl From<LogError> for SessionStoreError {
    fn from(error: LogError) -> Self {
        match error {
            LogError::Io(error) => Self::Io(error),
            LogError::Import(error) => error,
            other => Self::Validation(other.to_string()),
        }
    }
}

impl From<ApplyError> for SessionStoreError {
    fn from(error: ApplyError) -> Self {
        Self::Validation(error.to_string())
    }
}

/// Replays `lines` into a record, whose origin is the latest the log holds; `None` for an empty
/// log. A log that does not open with `Created` is corrupt.
fn record_from_lines(lines: &[LogLine]) -> Result<Option<StoredSession>, SessionStoreError> {
    let Some(session) = replay(lines)? else {
        return Ok(None);
    };
    let (
        Some(LogLine {
            event: SessionEvent::Created {
                branch, created_at, ..
            },
            ..
        }),
        Some(origin),
        Some(last),
    ) = (lines.first(), latest_origin(lines), lines.last())
    else {
        unreachable!("only a log opened by `Created` replays");
    };
    Ok(Some(StoredSession::new(
        origin.clone(),
        branch.clone(),
        *created_at,
        last.at,
        session,
    )))
}

/// Called with a symlink the scan refuses (never followed or repaired) and the error that says
/// so: it returns that error to fail the scan, or `Ok` to go on without the file.
type Refused<'a> = &'a dyn Fn(&Path, SessionStoreError) -> Result<(), SessionStoreError>;

/// The files of `dir` with extension `ext` named by a Session id; none when `dir` is missing.
fn session_files(
    dir: &Path,
    ext: &str,
    refused: Refused,
) -> Result<Vec<(Uuid, PathBuf)>, SessionStoreError> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    repair_private_directory(dir)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|e| e != ext) {
            continue;
        }
        let file_type = entry.file_type()?;
        if file_type.is_symlink()
            && let Err(error) = repair_private_file(&path)
        {
            refused(&path, error.into())?;
        }
        if !file_type.is_file() {
            continue;
        }
        if let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| Uuid::parse_str(stem).ok())
        {
            files.push((id, path));
        }
    }
    Ok(files)
}

/// The `.json` files of `dir` named by a Session id whose `.jsonl` beside them holds no complete
/// commit (none, or one torn by a crash during import): v4/v5 records not imported yet. A scan
/// reads these before the logs: an import writes the log and then removes the record, so a Session
/// another Client imports meanwhile is found in one or both, never in neither.
fn unimported_records(
    dir: &Path,
    refused: Refused,
) -> Result<Vec<(Uuid, PathBuf)>, SessionStoreError> {
    let mut files = session_files(dir, "json", refused)?;
    files.retain(|(_, json)| match probe_log(&json.with_extension("jsonl")) {
        Ok(probe) => probe.is_none(),
        Err(LogError::Io(error)) => error.kind() == io::ErrorKind::NotFound,
        Err(_) => false,
    });
    Ok(files)
}

/// The root log at `path`, probed, if it is the Session `id`; a log that cannot be read is
/// skipped with a warning.
fn probe_root(path: &Path, id: Uuid) -> Option<ListingProbe> {
    match probe_log(path) {
        Ok(Some(probe)) if probe.id == id && matches!(probe.kind, SessionKind::Root { .. }) => {
            Some(probe)
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "skipping a session log that cannot be read");
            None
        }
    }
}

/// A record not imported yet. `here` is the origin a v4 record takes; without one only a v5
/// record is read, since a v4 record stores no Launch Directory.
fn read_listed_record(
    json: &Path,
    id: Uuid,
    here: Option<&SessionOrigin>,
) -> Result<StoredSession, SessionStoreError> {
    let contents = read_private_file(json)?;
    let record = match here {
        Some(origin) => parse_record(&contents, origin)?,
        None => {
            let found = serde_json::from_str::<FormatProbe>(&contents)?.format;
            match found.as_deref().and_then(SessionFormat::from_marker) {
                Some(SessionFormat::V5) => {
                    let raw: RawV5Record = serde_json::from_str(&contents)?;
                    into_record(
                        raw.origin,
                        raw.branch,
                        raw.created_at,
                        raw.updated_at,
                        raw.session,
                    )?
                }
                Some(SessionFormat::V4) => {
                    return Err(SessionStoreError::Validation(
                        "a v4 record stores no launch directory".to_string(),
                    ));
                }
                None => return Err(SessionStoreError::UnsupportedFormat { found }),
            }
        }
    };
    let record = record.ensure_id(id)?;
    check_persistable(&record)?;
    Ok(record)
}

/// Adds the root Sessions with a turn that one Project directory holds. `here` limits them to
/// its Launch Directory and gives a v4 record its origin.
fn list_project(
    dir: &Path,
    here: Option<&SessionOrigin>,
    listed: &mut Vec<ListedSession>,
) -> Result<(), SessionStoreError> {
    let wanted = |origin: &SessionOrigin| {
        here.is_none_or(|here| origin.launch_directory() == here.launch_directory())
    };
    let skip = |path: &Path, error: SessionStoreError| {
        tracing::warn!(path = %path.display(), %error, "skipping a refused session file");
        Ok(())
    };
    let mut records = Vec::new();
    for (id, path) in unimported_records(dir, &skip)? {
        match read_listed_record(&path, id, here) {
            Ok(record)
                if matches!(record.session.kind(), SessionKind::Root { .. })
                    && !record.session.turns().is_empty()
                    && wanted(&record.origin) =>
            {
                records.push(ListedSession {
                    id,
                    launch_directory: record.origin.launch_directory().to_path_buf(),
                    title: record
                        .session
                        .turns()
                        .iter()
                        .find_map(|turn| match &**turn {
                            Turn::User(user) => Some(user.title()),
                            _ => None,
                        }),
                    updated_at: record.updated_at,
                })
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(
                path = %path.display(), %error, "skipping a session record that cannot be listed"
            ),
        }
    }
    let mut logs = Vec::new();
    for (id, path) in session_files(dir, "jsonl", &skip)? {
        if let Err(error) = repair_private_file(&path) {
            tracing::warn!(path = %path.display(), %error, "skipping a session log that cannot be read");
            continue;
        }
        if let Some(probe) = probe_root(&path, id)
            && probe.has_turns
            && wanted(&probe.origin)
        {
            logs.push(ListedSession {
                id,
                launch_directory: probe.origin.launch_directory().to_path_buf(),
                title: probe.title,
                updated_at: probe.last_at,
            });
        }
    }
    // A record imported during the scan is in both; its log is the one to show.
    records.retain(|record| logs.iter().all(|log: &ListedSession| log.id != record.id));
    listed.extend(logs);
    listed.extend(records);
    Ok(())
}

fn newest_first(mut listed: Vec<ListedSession>) -> Vec<ListedSession> {
    listed.sort_by_key(|listed| std::cmp::Reverse(listed.updated_at));
    listed
}

/// For a scan that fails on a refused file.
fn refuse(_: &Path, error: SessionStoreError) -> Result<(), SessionStoreError> {
    Err(error)
}

/// Where `latest` found a root: a log is read in full only if it is the best left.
enum Candidate {
    Log(Uuid, PathBuf),
    Record(Box<StoredSession>),
}

impl SessionStore {
    pub fn log_path(&self, session_id: Uuid) -> PathBuf {
        self.session_path(session_id).with_extension("jsonl")
    }

    pub fn child_log_path(&self, delegating_session_id: Uuid, session_id: Uuid) -> PathBuf {
        self.child_session_path(delegating_session_id, session_id)
            .with_extension("jsonl")
    }

    pub(crate) fn not_found(&self, session_id: Uuid) -> SessionStoreError {
        SessionStoreError::NotFound {
            session_id,
            project_key: self.project.key().as_str().to_string(),
        }
    }

    /// `error`, as `NotFound` when a file or its directory is missing and `Validation` when the
    /// contents are damaged.
    fn read_error(&self, error: io::Error, session_id: Uuid) -> SessionStoreError {
        match error.kind() {
            io::ErrorKind::NotFound => self.not_found(session_id),
            // Not UTF-8: the file is damaged, not unreadable.
            io::ErrorKind::InvalidData => SessionStoreError::Validation(error.to_string()),
            _ => SessionStoreError::Io(error),
        }
    }

    /// Repairs the private permissions of the directory `path` is in; a missing one is `NotFound`.
    fn repair_directory_of(&self, path: &Path, session_id: Uuid) -> Result<(), SessionStoreError> {
        path.parent()
            .map_or(Ok(()), repair_private_directory)
            .map_err(|error| self.read_error(error, session_id))
    }

    /// Repairs the private permissions of `path` and its directory; a missing one is `NotFound`.
    fn repair_for_read(&self, path: &Path, session_id: Uuid) -> Result<(), SessionStoreError> {
        self.repair_directory_of(path, session_id)?;
        repair_private_file(path).map_err(|error| self.read_error(error, session_id))
    }

    /// The Session the log at `path` holds and the seq of its last line.
    fn read_log_at(
        &self,
        path: &Path,
        session_id: Uuid,
    ) -> Result<(Seq, StoredSession), SessionStoreError> {
        self.repair_for_read(path, session_id)?;
        let lines = read_log(path).map_err(|error| match error {
            LogError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
                self.not_found(session_id)
            }
            other => other.into(),
        })?;
        let record = self.stored_from_lines(&lines, session_id)?;
        Ok((lines.last().map_or(0, |line| line.seq), record))
    }

    fn stored_from_lines(
        &self,
        lines: &[LogLine],
        session_id: Uuid,
    ) -> Result<StoredSession, SessionStoreError> {
        record_from_lines(lines)?
            .ok_or_else(|| self.not_found(session_id))?
            .ensure_id(session_id)
    }

    /// Reads a v4/v5 record that has not been imported into a log yet.
    fn read_unimported(
        &self,
        json: &Path,
        session_id: Uuid,
    ) -> Result<StoredSession, SessionStoreError> {
        self.repair_directory_of(json, session_id)?;
        let contents =
            read_private_file(json).map_err(|error| self.read_error(error, session_id))?;
        let record = parse_record(&contents, &self.origin)?.ensure_id(session_id)?;
        check_persistable(&record)?;
        Ok(record)
    }

    /// The Session `log` holds and the seq of its last line, or, when there is no log, the
    /// unimported record beside it, which has no line (0).
    fn read_at(
        &self,
        log: &Path,
        session_id: Uuid,
    ) -> Result<(Seq, StoredSession), SessionStoreError> {
        match self.read_log_at(log, session_id) {
            Err(SessionStoreError::NotFound { .. }) => {
                let record = self.read_unimported(&log.with_extension("json"), session_id)?;
                Ok((0, record))
            }
            result => result,
        }
    }

    /// A root Session replayed from its log (or read from its v4/v5 record, if not imported yet).
    pub fn read(&self, session_id: Uuid) -> Result<StoredSession, SessionStoreError> {
        Ok(self.read_at(&self.log_path(session_id), session_id)?.1)
    }

    /// A child Session read from its own root's `children` directory.
    pub fn read_child(
        &self,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<StoredSession, SessionStoreError> {
        Ok(self.read_child_with_seq(delegating_session_id, child_id)?.1)
    }

    /// As `read_child`, with the seq of the log's last line from the same read: the Subagent may
    /// start again and write between two.
    pub fn read_child_with_seq(
        &self,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<(Seq, StoredSession), SessionStoreError> {
        self.read_at(
            &self.child_log_path(delegating_session_id, child_id),
            child_id,
        )
    }

    /// The root of this Workspace Root whose log was written last. Every root log is probed for
    /// its `Created` line, its latest `SessionSet(Origin)` and the `at` of its last complete
    /// line, without parsing the Session, so one log whose Session cannot be replayed does not
    /// stop the listing; a log that cannot be probed is skipped with a warning. Probed logs and v4/v5
    /// records not imported yet then compete by when they were last written (a record by its
    /// `updated_at`), and the best is read in full. If that log does not replay, it is skipped with
    /// a warning and the next best is tried. A record that is corrupt is skipped the same way. The
    /// first such error is returned when no Session reads. A file that vanishes during the scan is
    /// skipped; a symlink or another I/O error still fails it. A log that cannot be probed is never
    /// reported, only logged: nothing says which Workspace Root it belongs to.
    /// Only `.json` files from an older miso is an error, so the user learns why `--continue`
    /// found nothing.
    pub fn latest(&self) -> Result<Option<StoredSession>, SessionStoreError> {
        let dir = self.project_dir();
        let mut candidates: Vec<(chrono::DateTime<chrono::Utc>, Candidate)> = Vec::new();
        let mut failure = None;
        let mut unsupported = 0;
        for (id, path) in unimported_records(&dir, &refuse)? {
            let record = match self.read_unimported(&path, id) {
                Ok(record) => record,
                Err(SessionStoreError::UnsupportedFormat { .. }) => {
                    unsupported += 1;
                    continue;
                }
                Err(error @ SessionStoreError::Io(_)) => return Err(error),
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "skipping a session record that cannot be read");
                    if !matches!(error, SessionStoreError::NotFound { .. }) {
                        failure.get_or_insert(error);
                    }
                    continue;
                }
            };
            if matches!(record.session.kind(), SessionKind::Root { .. })
                && record.origin.workspace_root() == self.origin.workspace_root()
            {
                candidates.push((record.updated_at, Candidate::Record(Box::new(record))));
            }
        }
        for (id, path) in session_files(&dir, "jsonl", &refuse)? {
            match self.repair_for_read(&path, id) {
                Err(SessionStoreError::NotFound { .. }) => {
                    tracing::warn!(path = %path.display(), "skipping a session log that vanished");
                    continue;
                }
                repaired => repaired?,
            }
            let Some(probe) = probe_root(&path, id) else {
                continue;
            };
            if probe.origin.workspace_root() == self.origin.workspace_root() {
                candidates.push((probe.last_at, Candidate::Log(id, path)));
            }
        }
        // Of equal times, a log wins over the record it was imported from.
        candidates.sort_by_key(|(at, candidate)| {
            std::cmp::Reverse((*at, matches!(candidate, Candidate::Log(..))))
        });
        for (_, candidate) in candidates {
            match candidate {
                Candidate::Record(record) => return Ok(Some(*record)),
                Candidate::Log(id, path) => match self.read_log_at(&path, id) {
                    Ok((_, record)) => return Ok(Some(record)),
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "skipping a session log that does not replay");
                        if !matches!(error, SessionStoreError::NotFound { .. }) {
                            failure.get_or_insert(error);
                        }
                    }
                },
            }
        }
        match failure {
            Some(error) => Err(error),
            None if unsupported > 0 => {
                Err(SessionStoreError::OnlyUnsupportedSessions { count: unsupported })
            }
            None => Ok(None),
        }
    }

    /// The root Sessions with a turn that were launched from this store's Launch Directory,
    /// newest first. Only this Project is scanned; a v4 record, which stores no origin, takes this
    /// store's, as `--continue` and resume give it.
    pub fn list(&self) -> Result<Vec<ListedSession>, SessionStoreError> {
        let mut listed = Vec::new();
        list_project(&self.project_dir(), Some(&self.origin), &mut listed)?;
        Ok(newest_first(listed))
    }

    /// Every Project's root Sessions with a turn under `store_root`, newest first. A v4 record is
    /// left out, with a warning: without a directory asked about it has no Launch Directory.
    pub fn list_all(store_root: &Path) -> Result<Vec<ListedSession>, SessionStoreError> {
        let projects = match fs::read_dir(store_root.join("sessions")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            projects => projects?,
        };
        let mut listed = Vec::new();
        for entry in projects {
            let project = entry.and_then(|entry| {
                let is_dir = entry.file_type()?.is_dir();
                Ok(is_dir.then(|| entry.path()))
            });
            let dir = match project {
                Ok(Some(dir)) => dir,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(%error, "skipping a project directory that cannot be read");
                    continue;
                }
            };
            if let Err(error) = list_project(&dir, None, &mut listed) {
                tracing::warn!(path = %dir.display(), %error, "skipping a project directory that cannot be listed");
            }
        }
        Ok(newest_first(listed))
    }

    /// What Subagent `child_id`'s own log answered each Request ID with, read without its lock. A
    /// log that does not exist answered nothing; one that cannot be read is an error.
    pub fn child_request_replies(
        &self,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<HashMap<RequestId, Reply>, SessionStoreError> {
        match read_log(&self.child_log_path(delegating_session_id, child_id)) {
            Ok(lines) => Ok(request_replies(&lines)),
            Err(LogError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Ok(HashMap::new())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The Subagents of `root` that opening it has to replay, in full: one whose last Assignment
    /// is open, and one whose last result `root` does not hold. Each log is scanned first, and
    /// a settled Subagent whose result is held is not replayed. A log the scan cannot read is
    /// replayed, as a v4/v5 record not imported yet is.
    pub fn children_to_recover(
        &self,
        root: &Session,
    ) -> Result<Vec<StoredSession>, SessionStoreError> {
        let mut files = self.child_files(root.id())?;
        files.retain(|(id, path)| {
            let last = repair_private_file(path)
                .ok()
                .and_then(|()| last_assignment(path, *id));
            last.is_none_or(
                |LastAssignment {
                     delegating_session_id,
                     number,
                     open,
                 }| {
                    delegating_session_id == root.id() && (open || !root.holds_result(*id, number))
                },
            )
        });
        Ok(self.replay_children(root.id(), files))
    }

    /// Child Sessions of one root, replayed in full. An unreadable log is skipped with a warning
    /// so one corrupt child cannot block resuming or continuing any root.
    pub fn children(
        &self,
        delegating_session_id: Uuid,
    ) -> Result<Vec<StoredSession>, SessionStoreError> {
        let files = self.child_files(delegating_session_id)?;
        Ok(self.replay_children(delegating_session_id, files))
    }

    /// Each Subagent of one root by id, with the path of its log, which may not be there yet.
    fn child_files(
        &self,
        delegating_session_id: Uuid,
    ) -> Result<Vec<(Uuid, PathBuf)>, SessionStoreError> {
        let dir = self
            .project_dir()
            .join(delegating_session_id.to_string())
            .join("children");
        let mut files = session_files(&dir, "jsonl", &refuse)?;
        for (id, json) in unimported_records(&dir, &refuse)? {
            // A torn log is in both lists; `read_at` falls back to the record for it.
            if !files.iter().any(|(logged, _)| *logged == id) {
                files.push((id, json.with_extension("jsonl")));
            }
        }
        Ok(files)
    }

    fn replay_children(
        &self,
        delegating_session_id: Uuid,
        files: Vec<(Uuid, PathBuf)>,
    ) -> Vec<StoredSession> {
        let mut children = Vec::new();
        for (id, path) in files {
            match self.read_at(&path, id) {
                Ok((_, record))
                    if matches!(
                        record.session.kind(),
                        SessionKind::Delegated(metadata)
                            if metadata.delegating_session_id == delegating_session_id
                    ) =>
                {
                    children.push(record)
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(
                    path = %path.display(), %error, "skipping unreadable session log"
                ),
            }
        }
        children
    }
}
