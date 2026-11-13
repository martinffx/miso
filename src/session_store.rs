use crate::agent::types::{RawSession, Session, SessionKind};
use crate::project::{Project, SessionOrigin};
use chrono::{DateTime, Utc};
use serde_json::Error as SerdeError;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

/// The on-disk format marker. V4 records are read (they take the store handle's origin) and
/// every write is V5. Any other marker is `SessionStoreError::UnsupportedFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SessionFormat {
    #[serde(rename = "miso-session-v4")]
    V4,
    #[serde(rename = "miso-session-v5")]
    V5,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub origin: SessionOrigin,
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session: Session,
}

impl SessionRecord {
    pub fn new(
        origin: SessionOrigin,
        branch: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        session: Session,
    ) -> Self {
        Self {
            origin,
            branch,
            created_at,
            updated_at,
            session,
        }
    }

    /// The record's identity is the session's own id; it is not stored as a
    /// separate key that could drift out of sync with it.
    pub fn id(&self) -> Uuid {
        self.session.id()
    }
}

impl serde::Serialize for SessionRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// The v5 wire shape; the format marker is written here, not held by the record.
        #[derive(serde::Serialize)]
        struct Wire<'a> {
            format: SessionFormat,
            origin: &'a SessionOrigin,
            branch: &'a Option<String>,
            created_at: DateTime<Utc>,
            updated_at: DateTime<Utc>,
            session: &'a Session,
        }
        Wire {
            format: SessionFormat::V5,
            origin: &self.origin,
            branch: &self.branch,
            created_at: self.created_at,
            updated_at: self.updated_at,
            session: &self.session,
        }
        .serialize(serializer)
    }
}

/// The input for a stored record, tagged by its format marker so a v4 record cannot carry an
/// origin and a v5 record cannot lack one. An `origin` field on a v4 record is ignored.
/// `SessionRecord` is not `Deserialize`: `into_record` validates the session.
#[derive(serde::Deserialize)]
#[serde(tag = "format")]
enum RawSessionRecord {
    #[serde(rename = "miso-session-v4")]
    V4 {
        branch: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        session: RawSession,
    },
    #[serde(rename = "miso-session-v5")]
    V5 {
        origin: SessionOrigin,
        branch: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        session: RawSession,
    },
}

/// Test-only convenience so fixtures and round-trip tests can read a record
/// with `serde_json::from_str`. Production reads go through `parse_record`,
/// which reports rule violations as typed `SessionStoreError`s.
#[cfg(test)]
impl<'de> serde::Deserialize<'de> for SessionRecord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = <RawSessionRecord as serde::Deserialize>::deserialize(deserializer)?;
        raw.into_record(&test_origin())
            .map_err(serde::de::Error::custom)
    }
}

impl RawSessionRecord {
    /// `v4_origin` is the origin a v4 record (which stores none) takes.
    fn into_record(self, v4_origin: &SessionOrigin) -> Result<SessionRecord, SessionStoreError> {
        let (origin, branch, created_at, updated_at, session) = match self {
            Self::V4 {
                branch,
                created_at,
                updated_at,
                session,
            } => (v4_origin.clone(), branch, created_at, updated_at, session),
            Self::V5 {
                origin,
                branch,
                created_at,
                updated_at,
                session,
            } => {
                if !origin.workspace_root.is_absolute() || !origin.launch_directory.is_absolute() {
                    return Err(SessionStoreError::Validation(
                        "v5 record origin paths must be absolute".to_string(),
                    ));
                }
                (origin, branch, created_at, updated_at, session)
            }
        };
        let session = Session::try_from(session)
            .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
        Ok(SessionRecord {
            origin,
            branch,
            created_at,
            updated_at,
            session,
        })
    }
}

#[derive(Default)]
struct DirectoryScan {
    records: Vec<SessionRecord>,
    /// Files skipped because an older miso wrote them.
    unsupported: usize,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    root: PathBuf,
    project: Project,
    /// The v4 fallback at parse, and the origin stamped on every write.
    origin: SessionOrigin,
    /// Test seam: how many fsyncs `write` issued.
    #[cfg(test)]
    syncs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl SessionStore {
    pub fn new(root: PathBuf, project: Project, origin: SessionOrigin) -> Self {
        Self {
            root,
            project,
            origin,
            #[cfg(test)]
            syncs: Default::default(),
        }
    }

    /// The same store stamping `origin` instead.
    pub fn with_origin(&self, origin: SessionOrigin) -> Self {
        Self {
            origin,
            ..self.clone()
        }
    }

    /// Test constructor: every test store shares one fixed origin.
    #[cfg(test)]
    pub(crate) fn for_test(root: PathBuf, project: Project) -> Self {
        Self::new(root, project, test_origin())
    }

    fn sync(&self, file: &std::fs::File) -> io::Result<()> {
        #[cfg(test)]
        self.syncs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        file.sync_all()
    }

    pub fn from_config_root(config_root: PathBuf, project: Project, origin: SessionOrigin) -> Self {
        Self::new(config_root, project, origin)
    }

    pub fn project_key(&self) -> &str {
        self.project.key().as_str()
    }

    pub fn origin(&self) -> &SessionOrigin {
        &self.origin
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
            SessionKind::Root { .. } => self.session_path(record.id()),
        }
    }

    pub fn write(&self, record: &SessionRecord) -> Result<(), SessionStoreError> {
        check_persistable(record)?;
        // Sessions are valid by construction; this only catches a transition
        // that regresses, in debug builds and tests.
        record.session.debug_assert_valid();
        let path = self.record_path(record);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("session path has no parent"))?;
        create_private_directory(parent)?;
        repair_private_directory(parent)?;
        reject_symlink(&path)?;
        let json = serde_json::to_vec(record)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&json)?;
        repair_private_file(temporary.path())?;
        let sync = needs_sync(path.exists());
        if sync {
            // Fails the write only here, before the rename: no record is in place yet.
            self.sync(temporary.as_file())?;
        }
        temporary.persist(&path).map_err(|error| error.error)?;
        repair_private_file(&path)?;
        // The record is already in place, so a directory sync failure is only logged.
        #[cfg(unix)]
        if sync && let Err(error) = std::fs::File::open(parent).and_then(|dir| self.sync(&dir)) {
            tracing::warn!(%error, "could not sync the session directory");
        }
        Ok(())
    }

    /// Removes a root Session's record. A missing record is not an error.
    pub(crate) fn remove(&self, session_id: Uuid) -> Result<(), SessionStoreError> {
        match std::fs::remove_file(self.session_path(session_id)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn checkpoint_recovery(
        &self,
        record: &SessionRecord,
        session: Session,
    ) -> Result<(), SessionStoreError> {
        self.write(&SessionRecord {
            origin: self.origin.clone(),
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
        let record = parse_record(&contents, &self.origin)?;
        if record.id() != session_id {
            return Err(SessionStoreError::Validation(
                "record id must match requested session id".to_string(),
            ));
        }
        check_persistable(&record)?;
        Ok(record)
    }

    /// The most recently updated readable root. Files from an older miso are
    /// skipped; if they are all there is, that is an error rather than "no
    /// sessions", so the user learns why `--continue` found nothing.
    pub fn latest(&self) -> Result<Option<SessionRecord>, SessionStoreError> {
        let scan = self.scan_roots()?;
        if scan.records.is_empty() && scan.unsupported > 0 {
            return Err(SessionStoreError::OnlyUnsupportedSessions {
                count: scan.unsupported,
            });
        }
        // Only Sessions of this Workspace Root; v4 records took the handle's origin.
        Ok(scan
            .records
            .into_iter()
            .filter(|record| record.origin.workspace_root == self.origin.workspace_root)
            .max_by_key(|record| record.updated_at))
    }

    /// Ordinary Sessions eligible for root activation. A corrupt record here fails
    /// the call, matching the existing behavior `latest()` relies on; a record
    /// from an older miso is skipped with a warning. Children live in their own
    /// root's subdirectory (see `child_session_path`), so this scan never
    /// encounters them, corrupt or otherwise.
    #[cfg(test)]
    pub fn roots(&self) -> Result<Vec<SessionRecord>, SessionStoreError> {
        Ok(self.scan_roots()?.records)
    }

    fn scan_roots(&self) -> Result<DirectoryScan, SessionStoreError> {
        let mut scan = Self::scan_directory(&self.project_dir(), false, &self.origin)?;
        scan.records
            .retain(|record| matches!(record.session.kind(), SessionKind::Root { .. }));
        Ok(scan)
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
        Ok(Self::scan_directory(&dir, true, &self.origin)?
            .records
            .into_iter()
            .filter(|record| match record.session.kind() {
                SessionKind::Delegated(metadata) => {
                    metadata.delegating_session_id == delegating_session_id
                }
                SessionKind::Root { .. } => false,
            })
            .collect())
    }

    fn scan_directory(
        dir: &std::path::Path,
        skip_invalid: bool,
        origin: &SessionOrigin,
    ) -> Result<DirectoryScan, SessionStoreError> {
        match fs::symlink_metadata(dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(DirectoryScan::default());
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        repair_private_directory(dir)?;

        let mut scan = DirectoryScan::default();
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
            match Self::load_record(&entry.path(), expected_id, origin) {
                Ok(record) => scan.records.push(record),
                Err(error @ SessionStoreError::UnsupportedFormat { .. }) => {
                    // Not corruption: a file written by an older miso. Skipped
                    // even in strict mode so it cannot block newer sessions.
                    tracing::warn!(
                        path = %entry.path().display(),
                        error = %error,
                        "skipping session record from an older miso"
                    );
                    scan.unsupported += 1;
                }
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

        Ok(scan)
    }

    fn load_record(
        path: &std::path::Path,
        expected_id: Uuid,
        origin: &SessionOrigin,
    ) -> Result<SessionRecord, SessionStoreError> {
        repair_private_file(path)?;
        let contents = fs::read_to_string(path)?;
        let record = parse_record(&contents, origin)?;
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

#[cfg(test)]
pub(crate) fn test_origin() -> SessionOrigin {
    SessionOrigin {
        workspace_root: PathBuf::from("/tmp/projects/miso"),
        launch_directory: PathBuf::from("/tmp/projects/miso"),
    }
}

/// Only a record's first write is synced, so a new Session is never left empty or torn after a
/// power cut. A rewrite stays unsynced: losing it leaves the older version (ADR-0011).
fn needs_sync(record_exists: bool) -> bool {
    !record_exists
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
    #[error(
        "session record has {}; it was written by an older miso and is not migrated",
        describe_format(.found)
    )]
    UnsupportedFormat { found: Option<String> },
    #[error("{count} session(s) from an older miso are not supported")]
    OnlyUnsupportedSessions { count: usize },
}

/// How an unsupported marker reads in an error: a missing one in words, a
/// foreign one quoted.
fn describe_format(found: &Option<String>) -> String {
    match found {
        Some(format) => format!("unsupported format {format:?}"),
        None => "no format marker".to_string(),
    }
}

/// Reads only the format marker, so an old file is reported as unsupported
/// instead of failing deep inside `session` (serde reports missing fields last).
#[derive(serde::Deserialize)]
struct FormatProbe {
    format: Option<String>,
}

/// Parses stored bytes: JSON into the input structs, then the validating
/// conversion (v4 takes `v4_origin`). A rule violation is a `Validation` error carrying the rule's
/// message; malformed JSON is a `Parse` error.
fn parse_record(
    contents: &str,
    v4_origin: &SessionOrigin,
) -> Result<SessionRecord, SessionStoreError> {
    let probe = serde_json::from_str::<FormatProbe>(contents)?;
    let supported = probe.format.as_deref().is_some_and(|format| {
        serde_json::from_value::<SessionFormat>(serde_json::Value::String(format.to_owned()))
            .is_ok()
    });
    if !supported {
        return Err(SessionStoreError::UnsupportedFormat {
            found: probe.format,
        });
    }
    serde_json::from_str::<RawSessionRecord>(contents)?.into_record(v4_origin)
}

/// Store policy (not a `Session` rule): a streaming assistant turn with no
/// tool checkpoint is in-flight text and is never a stored state.
fn check_persistable(record: &SessionRecord) -> Result<(), SessionStoreError> {
    if record.session.turns().iter().any(|turn| {
        matches!(
            &**turn,
            crate::agent::types::Turn::Assistant(assistant)
                if assistant.status() == crate::agent::types::TurnStatus::Streaming
                    && !assistant.items().iter().any(|item| matches!(&**item, crate::agent::types::Item::Tool(_)))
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
