use crate::agent::types::{Session, SessionKind, SessionValidationError};
use crate::project::Project;
use chrono::{DateTime, Utc};
use serde_json::Error as SerdeError;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session: Session,
}

impl SessionRecord {
    /// The record's identity is the session's own id; there is no separately
    /// stored `id` field to drift out of sync with it. Kept as an on-disk
    /// JSON key for backward compatibility (existing tooling/scripts may read
    /// the raw file), but derived here rather than independently settable.
    pub fn id(&self) -> Uuid {
        self.session.id()
    }
}

impl serde::Serialize for SessionRecord {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("SessionRecord", 5)?;
        state.serialize_field("id", &self.id())?;
        state.serialize_field("branch", &self.branch)?;
        state.serialize_field("created_at", &self.created_at)?;
        state.serialize_field("updated_at", &self.updated_at)?;
        state.serialize_field("session", &self.session)?;
        state.end()
    }
}

impl<'de> serde::Deserialize<'de> for SessionRecord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // `id` is redundant with `session.id`, which is the source of truth.
        // A missing `id` is accepted (legacy/derived); a present one must agree
        // with the session's id or the record is rejected at this boundary.
        #[derive(serde::Deserialize)]
        struct Raw {
            #[serde(default)]
            id: Option<Uuid>,
            branch: Option<String>,
            created_at: DateTime<Utc>,
            updated_at: DateTime<Utc>,
            session: Session,
        }
        let raw = Raw::deserialize(deserializer)?;
        if raw.id.is_some_and(|id| id != raw.session.id()) {
            return Err(serde::de::Error::custom("record id must match session id"));
        }
        Ok(SessionRecord {
            branch: raw.branch,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
            session: raw.session,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    root: PathBuf,
    project: Project,
}

impl SessionStore {
    pub fn new(root: PathBuf, project: Project) -> Self {
        Self { root, project }
    }

    pub fn from_config_root(config_root: PathBuf, project: Project) -> Self {
        Self::new(config_root, project)
    }

    pub fn project_key(&self) -> &str {
        self.project.key().as_str()
    }

    pub fn project_branch(&self) -> Option<&str> {
        self.project.branch()
    }

    pub fn session_path(&self, session_id: Uuid) -> PathBuf {
        self.project_dir().join(format!("{session_id}.json"))
    }

    /// Children live under their own root's subdirectory rather than flat in the
    /// project directory, so `children(parent_id)` never has to scan siblings
    /// belonging to other roots (or other roots' children) to find its own.
    pub(crate) fn child_session_path(
        &self,
        delegating_session_id: Uuid,
        session_id: Uuid,
    ) -> PathBuf {
        self.project_dir()
            .join(delegating_session_id.to_string())
            .join("children")
            .join(format!("{session_id}.json"))
    }

    fn record_path(&self, record: &SessionRecord) -> PathBuf {
        match record.session.kind() {
            SessionKind::Delegated(metadata) => {
                self.child_session_path(metadata.delegating_session_id, record.id())
            }
            SessionKind::Root => self.session_path(record.id()),
        }
    }

    pub fn write(&self, record: &SessionRecord) -> Result<(), SessionStoreError> {
        validate_record(record)?;
        let path = self.record_path(record);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("session path has no parent"))?;
        create_private_directory(parent)?;
        repair_private_directory(parent)?;
        reject_symlink(&path)?;
        let json = serde_json::to_string_pretty(record)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(json.as_bytes())?;
        repair_private_file(temporary.path())?;
        temporary.as_file().sync_all()?;
        temporary.persist(&path).map_err(|error| error.error)?;
        repair_private_file(&path)?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn checkpoint_recovery(
        &self,
        record: &SessionRecord,
        session: Session,
    ) -> Result<(), SessionStoreError> {
        self.write(&SessionRecord {
            session,
            ..record.clone()
        })
    }

    pub fn read(&self, session_id: Uuid) -> Result<SessionRecord, SessionStoreError> {
        self.read_at(&self.session_path(session_id), session_id)
    }

    /// Reads a specific child directly by its own root, without scanning. The
    /// coordinator already knows its own root id for every lookup it performs.
    pub(crate) fn read_child(
        &self,
        delegating_session_id: Uuid,
        child_id: Uuid,
    ) -> Result<SessionRecord, SessionStoreError> {
        self.read_at(
            &self.child_session_path(delegating_session_id, child_id),
            child_id,
        )
    }

    fn read_at(
        &self,
        path: &std::path::Path,
        session_id: Uuid,
    ) -> Result<SessionRecord, SessionStoreError> {
        let not_found = || SessionStoreError::NotFound {
            session_id,
            project_key: self.project.key().as_str().to_string(),
        };
        if let Some(parent) = path.parent() {
            repair_private_directory(parent).map_err(|err| match err.kind() {
                io::ErrorKind::NotFound => not_found(),
                _ => SessionStoreError::Io(err),
            })?;
        }
        repair_private_file(path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => not_found(),
            _ => SessionStoreError::Io(err),
        })?;
        let contents = fs::read_to_string(path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => not_found(),
            _ => SessionStoreError::Io(err),
        })?;
        let record = parse_record(&contents)?;
        if record.id() != session_id {
            return Err(SessionStoreError::Validation(
                "record id must match requested session id".to_string(),
            ));
        }
        check_persistable(&record)?;
        Ok(record)
    }

    pub fn latest(&self) -> Result<Option<SessionRecord>, SessionStoreError> {
        Ok(self
            .roots()?
            .into_iter()
            .max_by_key(|record| record.updated_at))
    }

    /// Ordinary Sessions eligible for root activation. A corrupt record here fails
    /// the call, matching the existing behavior `latest()` relies on. Children live
    /// in their own root's subdirectory (see `child_session_path`), so this scan
    /// never encounters them, corrupt or otherwise.
    pub fn roots(&self) -> Result<Vec<SessionRecord>, SessionStoreError> {
        Ok(Self::scan_directory(&self.project_dir(), false)?
            .into_iter()
            .filter(|record| matches!(record.session.kind(), SessionKind::Root))
            .collect())
    }

    /// Child transcripts for inspection, without recovery or execution. Reads
    /// only this root's own subdirectory, never siblings belonging to other
    /// roots or their children. An unreadable record is skipped with a warning
    /// rather than failing the whole scan, so one corrupt child file cannot
    /// block resuming, switching to, or continuing any root.
    pub fn children(
        &self,
        delegating_session_id: Uuid,
    ) -> Result<Vec<SessionRecord>, SessionStoreError> {
        let dir = self
            .project_dir()
            .join(delegating_session_id.to_string())
            .join("children");
        Ok(Self::scan_directory(&dir, true)?
            .into_iter()
            .filter(|record| match record.session.kind() {
                SessionKind::Delegated(metadata) => {
                    metadata.delegating_session_id == delegating_session_id
                }
                SessionKind::Root => false,
            })
            .collect())
    }

    fn scan_directory(
        dir: &std::path::Path,
        skip_invalid: bool,
    ) -> Result<Vec<SessionRecord>, SessionStoreError> {
        match fs::symlink_metadata(dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        repair_private_directory(dir)?;

        let mut records = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                repair_private_file(&entry.path())?;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(expected_id) = entry
                .path()
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| Uuid::parse_str(stem).ok())
            else {
                continue;
            };
            match Self::load_record(&entry.path(), expected_id) {
                Ok(record) => records.push(record),
                Err(error) if skip_invalid => {
                    tracing::warn!(
                        path = %entry.path().display(),
                        error = %error,
                        "skipping unreadable session record"
                    );
                }
                Err(error) => return Err(error),
            }
        }

        Ok(records)
    }

    fn load_record(
        path: &std::path::Path,
        expected_id: Uuid,
    ) -> Result<SessionRecord, SessionStoreError> {
        repair_private_file(path)?;
        let contents = fs::read_to_string(path)?;
        let record = parse_record(&contents)?;
        if record.id() != expected_id {
            return Err(SessionStoreError::Validation(
                "record id must match scanned session id".to_string(),
            ));
        }
        check_persistable(&record)?;
        Ok(record)
    }

    fn project_dir(&self) -> PathBuf {
        self.root.join("sessions").join(self.project.key().as_str())
    }
}

#[cfg(unix)]
fn create_private_directory(path: &std::path::Path) -> Result<(), io::Error> {
    use std::os::unix::fs::DirBuilderExt;

    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_directory(path: &std::path::Path) -> Result<(), io::Error> {
    fs::create_dir_all(path)
}

#[cfg(unix)]
fn repair_private_directory(path: &std::path::Path) -> Result<(), io::Error> {
    repair_private_permissions(path, 0o700)
}

#[cfg(not(unix))]
fn repair_private_directory(_path: &std::path::Path) -> Result<(), io::Error> {
    Ok(())
}

#[cfg(unix)]
fn repair_private_file(path: &std::path::Path) -> Result<(), io::Error> {
    repair_private_permissions(path, 0o600)
}

#[cfg(unix)]
fn repair_private_permissions(path: &std::path::Path, mode: u32) -> Result<(), io::Error> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to repair permissions on symbolic link",
        ));
    }
    if metadata.permissions().mode() & 0o7777 != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(unix)]
fn reject_symlink(path: &std::path::Path) -> Result<(), io::Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to replace symbolic link",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn reject_symlink(_path: &std::path::Path) -> Result<(), io::Error> {
    Ok(())
}

#[cfg(not(unix))]
fn repair_private_file(_path: &std::path::Path) -> Result<(), io::Error> {
    Ok(())
}

#[derive(Debug, Error)]
pub enum SessionStoreError {
    #[error("session store I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("failed to parse session record: {0}")]
    Parse(#[from] SerdeError),
    #[error("session {session_id} not found in project {project_key}")]
    NotFound {
        session_id: Uuid,
        project_key: String,
    },
    #[error("invalid session record: {0}")]
    Validation(String),
}

/// Parses stored bytes. A `Session` rule violation is rejected inside
/// `Session`'s own parse boundary; it is re-classified here as `Validation`
/// (not `Parse`) so callers see the same error class and message as before
/// the rules moved into deserialization.
fn parse_record(contents: &str) -> Result<SessionRecord, SessionStoreError> {
    serde_json::from_str::<SessionRecord>(contents).map_err(|error| {
        match SessionValidationError::from_parse_message(&error.to_string()) {
            Some(reason) => SessionStoreError::Validation(reason.to_string()),
            None => SessionStoreError::Parse(error),
        }
    })
}

/// Write-side gate: the same `Session::validate()` that guards parse runs
/// again before persisting. It is not redundant: the cross-turn rules
/// (at most one Pending user turn, at most one active assistant turn, unique
/// tool call ids) are not preserved by the transitions themselves —
/// `Session::create_pending_user_turn` appends a Pending turn
/// unconditionally, so a second call yields a state `validate()` rejects —
/// and this is the only place that stops such a session reaching disk.
fn validate_record(record: &SessionRecord) -> Result<(), SessionStoreError> {
    check_persistable(record)?;
    record
        .session
        .validate()
        .map_err(|err| SessionStoreError::Validation(err.to_string()))
}

/// Store policy (not a `Session` rule): a streaming assistant turn with no
/// tool checkpoint is in-flight text and is never a stored state.
fn check_persistable(record: &SessionRecord) -> Result<(), SessionStoreError> {
    if record.session.turns().iter().any(|turn| {
        matches!(
            turn,
            crate::agent::types::Turn::Assistant(assistant)
                if assistant.status() == crate::agent::types::TurnStatus::Streaming
                    && !assistant.items().iter().any(|item| matches!(item, crate::agent::types::Item::Tool(_)))
        )
    }) {
        return Err(SessionStoreError::Validation(
            "stored sessions must not contain streaming assistant turns".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod pinned_serialization_tests;
