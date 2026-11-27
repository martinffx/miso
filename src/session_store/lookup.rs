//! Finding Sessions in their logs: `--continue`, resume and child listing read `<id>.jsonl` files
//! through `read_log`, never taking a writer's lock. A v4/v5 `<id>.json` with no log beside it is
//! still found and read as a record; opening it for writing imports it (`SessionLog::open_writer`).

use super::log::{LogError, LogLine, latest_origin, read_log, replay};
use super::{
    SessionStore, SessionStoreError, StoredSession, check_persistable, parse_record,
    repair_private_directory, repair_private_file,
};
use crate::agent::types::SessionKind;
use crate::agent::types::event::{ApplyError, SessionEvent};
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

/// The log's first line says what the Session is: only `Created` may open a log.
fn created(lines: &[LogLine]) -> Option<&SessionEvent> {
    lines
        .first()
        .map(|line| &line.event)
        .filter(|event| matches!(event, SessionEvent::Created { .. }))
}

/// Replays `lines` into a record, whose origin is the latest the log holds; `None` for an empty
/// log.
fn record_from_lines(lines: &[LogLine]) -> Result<Option<StoredSession>, SessionStoreError> {
    let (
        Some(SessionEvent::Created {
            branch, created_at, ..
        }),
        Some(origin),
        Some(last),
    ) = (created(lines), latest_origin(lines), lines.last())
    else {
        return Ok(None);
    };
    let session = replay(lines)
        .map_err(SessionStoreError::from)?
        .expect("a log with lines replays");
    Ok(Some(StoredSession::new(
        origin.clone(),
        branch.clone(),
        *created_at,
        last.at,
        session,
    )))
}

/// The files of `dir` with extension `ext` named by a Session id; none when `dir` is missing.
fn session_files(dir: &Path, ext: &str) -> Result<Vec<(Uuid, PathBuf)>, SessionStoreError> {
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
        if file_type.is_symlink() {
            // Refused with an error, never followed or repaired.
            repair_private_file(&path)?;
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
/// commit (none, or one torn by a crash during import): v4/v5 records not imported yet.
fn unimported_records(dir: &Path) -> Result<Vec<(Uuid, PathBuf)>, SessionStoreError> {
    let mut files = session_files(dir, "json")?;
    files.retain(|(_, json)| match read_log(&json.with_extension("jsonl")) {
        Ok(lines) => lines.is_empty(),
        Err(LogError::Io(error)) => error.kind() == io::ErrorKind::NotFound,
        Err(_) => false,
    });
    Ok(files)
}

/// Where `latest` found the newest root; a log carries the lines the scan already read.
enum Candidate {
    Log(Uuid, PathBuf, Vec<LogLine>),
    Record(Box<StoredSession>),
}

impl SessionStore {
    pub(crate) fn log_path(&self, session_id: Uuid) -> PathBuf {
        self.session_path(session_id).with_extension("jsonl")
    }

    pub(crate) fn child_log_path(&self, delegating_session_id: Uuid, session_id: Uuid) -> PathBuf {
        self.child_session_path(delegating_session_id, session_id)
            .with_extension("jsonl")
    }

    pub(crate) fn not_found(&self, session_id: Uuid) -> SessionStoreError {
        SessionStoreError::NotFound {
            session_id,
            project_key: self.project.key().as_str().to_string(),
        }
    }

    /// Repairs the private permissions of `path` and its directory; a missing one is `NotFound`.
    fn repair_for_read(&self, path: &Path, session_id: Uuid) -> Result<(), SessionStoreError> {
        let missing = |error: io::Error| match error.kind() {
            io::ErrorKind::NotFound => self.not_found(session_id),
            _ => SessionStoreError::Io(error),
        };
        if let Some(parent) = path.parent() {
            repair_private_directory(parent).map_err(missing)?;
        }
        repair_private_file(path).map_err(missing)
    }

    fn read_log_at(
        &self,
        path: &Path,
        session_id: Uuid,
    ) -> Result<StoredSession, SessionStoreError> {
        self.repair_for_read(path, session_id)?;
        let lines = read_log(path).map_err(|error| match error {
            LogError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
                self.not_found(session_id)
            }
            other => other.into(),
        })?;
        self.stored_from_lines(&lines, session_id)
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
        self.repair_for_read(json, session_id)?;
        let record =
            parse_record(&fs::read_to_string(json)?, &self.origin)?.ensure_id(session_id)?;
        check_persistable(&record)?;
        Ok(record)
    }

    /// The Session `log` holds, or the unimported record beside it when there is no log.
    fn read_at(&self, log: &Path, session_id: Uuid) -> Result<StoredSession, SessionStoreError> {
        match self.read_log_at(log, session_id) {
            Err(SessionStoreError::NotFound { .. }) => {
                self.read_unimported(&log.with_extension("json"), session_id)
            }
            result => result,
        }
    }

    /// A root Session replayed from its log (or read from its v4/v5 record, if not imported yet).
    pub fn read(&self, session_id: Uuid) -> Result<StoredSession, SessionStoreError> {
        self.read_at(&self.log_path(session_id), session_id)
    }

    /// A child Session read from its own root's `children` directory.
    pub(crate) fn read_child(
        &self,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<StoredSession, SessionStoreError> {
        self.read_at(
            &self.child_log_path(delegating_session_id, child_id),
            child_id,
        )
    }

    /// The root of this Workspace Root whose log was written last. Each root log is scanned for
    /// its `Created` line, the latest `SessionSet(Origin)` and the last line's `at`, so this is
    /// O(total log bytes), accepted because the origin may be on any line. A log whose first line
    /// does not parse is skipped.
    /// A v4/v5 record not imported yet competes by its `updated_at`. Only `.json` files from an
    /// older miso is an error, so the user learns why `--continue` found nothing.
    pub fn latest(&self) -> Result<Option<StoredSession>, SessionStoreError> {
        let dir = self.project_dir();
        let mut best: Option<(chrono::DateTime<chrono::Utc>, Candidate)> = None;
        for (id, path) in session_files(&dir, "jsonl")? {
            let lines = match read_log(&path) {
                Ok(lines) => lines,
                Err(LogError::Corrupt { line: 1, .. }) => {
                    tracing::warn!(path = %path.display(), "skipping a session log with an unreadable first line");
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let (
                Some(SessionEvent::Created {
                    id: created_id,
                    kind,
                    ..
                }),
                Some(origin),
                Some(last),
            ) = (created(&lines), latest_origin(&lines), lines.last())
            else {
                continue;
            };
            if *created_id != id
                || !matches!(kind, SessionKind::Root { .. })
                || origin.workspace_root() != self.origin.workspace_root()
            {
                continue;
            }
            if best.as_ref().is_none_or(|(at, _)| last.at > *at) {
                best = Some((last.at, Candidate::Log(id, path, lines)));
            }
        }
        let mut unsupported = 0;
        for (id, path) in unimported_records(&dir)? {
            let record = match self.read_unimported(&path, id) {
                Ok(record) => record,
                Err(SessionStoreError::UnsupportedFormat { .. }) => {
                    unsupported += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if matches!(record.session.kind(), SessionKind::Root { .. })
                && record.origin.workspace_root() == self.origin.workspace_root()
                && best.as_ref().is_none_or(|(at, _)| record.updated_at > *at)
            {
                best = Some((record.updated_at, Candidate::Record(Box::new(record))));
            }
        }
        match best {
            Some((_, Candidate::Record(record))) => Ok(Some(*record)),
            Some((_, Candidate::Log(id, path, lines))) => {
                self.repair_for_read(&path, id)?;
                self.stored_from_lines(&lines, id).map(Some)
            }
            None if unsupported > 0 => {
                Err(SessionStoreError::OnlyUnsupportedSessions { count: unsupported })
            }
            None => Ok(None),
        }
    }

    /// Child Sessions of one root, replayed in full. An unreadable log is skipped with a warning
    /// so one corrupt child cannot block resuming or continuing any root.
    pub fn children(
        &self,
        delegating_session_id: Uuid,
    ) -> Result<Vec<StoredSession>, SessionStoreError> {
        let dir = self
            .project_dir()
            .join(delegating_session_id.to_string())
            .join("children");
        let mut children = Vec::new();
        let mut files = session_files(&dir, "jsonl")?;
        for (id, json) in unimported_records(&dir)? {
            // A torn log is in both lists; `read_at` falls back to the record for it.
            if !files.iter().any(|(logged, _)| *logged == id) {
                files.push((id, json.with_extension("jsonl")));
            }
        }
        for (id, path) in files {
            match self.read_at(&path, id) {
                Ok(record)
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
        Ok(children)
    }
}
