use crate::agent::types::{RawSession, Session};
use crate::project::{Project, SessionOrigin};
use chrono::{DateTime, Utc};
use serde_json::Error as SerdeError;
use std::fs;
use std::io;
use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

/// The marker of an old whole-file record. V4 and V5 are import-only: they are read (a V4 takes
/// the store handle's origin) and turned into a Session Log, never written. Any other marker is
/// `SessionStoreError::UnsupportedFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SessionFormat {
    #[serde(rename = "miso-session-v4")]
    V4,
    #[serde(rename = "miso-session-v5")]
    V5,
}

impl SessionFormat {
    /// The format a marker string names, derived from the serde renames.
    fn from_marker(marker: &str) -> Option<Self> {
        use serde::Deserialize as _;
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(marker))
            .ok()
    }
}

/// A Session as found in the Session Store, with its origin, branch and times.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StoredSession {
    /// Always `SessionFormat::V5`; only tests serialise a `StoredSession` (the golden, origin
    /// and record-lookup tests, to stage `.json` files and prove the v5 fixtures round-trip).
    format: SessionFormat,
    pub origin: SessionOrigin,
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session: Session,
}

impl StoredSession {
    pub fn new(
        origin: SessionOrigin,
        branch: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        session: Session,
    ) -> Self {
        Self {
            format: SessionFormat::V5,
            origin,
            branch,
            created_at,
            updated_at,
            session,
        }
    }

    /// `self` if it is the Session `session_id`, else a `Validation` error.
    pub(crate) fn ensure_id(self, session_id: Uuid) -> Result<Self, SessionStoreError> {
        if self.id() == session_id {
            Ok(self)
        } else {
            Err(SessionStoreError::Validation(
                "record id must match requested session id".to_string(),
            ))
        }
    }

    /// The record's identity is the session's own id; it is not stored as a
    /// separate key that could drift out of sync with it.
    pub fn id(&self) -> Uuid {
        self.session.id()
    }
}

/// The input for a v4 record. It stores no origin; an `origin` field is ignored.
/// `StoredSession` is not `Deserialize`: `into_record` validates the session.
#[derive(serde::Deserialize)]
struct RawV4Record {
    branch: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    session: RawSession,
}

/// The input for a v5 record.
#[derive(serde::Deserialize)]
struct RawV5Record {
    origin: SessionOrigin,
    branch: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    session: RawSession,
}

/// Test-only convenience so fixtures and round-trip tests can read a record
/// with `serde_json::from_str`. Production reads go through `parse_record`,
/// which reports rule violations as typed `SessionStoreError`s.
#[cfg(test)]
impl<'de> serde::Deserialize<'de> for StoredSession {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
        parse_record(&value.to_string(), &test_origin()).map_err(serde::de::Error::custom)
    }
}

/// Validates the session and assembles the record; `origin` is the v5 origin or the v4 fallback.
fn into_record(
    origin: SessionOrigin,
    branch: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    session: RawSession,
) -> Result<StoredSession, SessionStoreError> {
    let session = Session::try_from(session)
        .map_err(|error| SessionStoreError::Validation(error.to_string()))?;
    Ok(StoredSession::new(
        origin, branch, created_at, updated_at, session,
    ))
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    root: PathBuf,
    project: Project,
    /// The v4 fallback at parse, and the origin the Live Session's writers stamp.
    origin: SessionOrigin,
}

impl SessionStore {
    pub fn new(root: PathBuf, project: Project, origin: SessionOrigin) -> Self {
        Self {
            root,
            project,
            origin,
        }
    }

    /// Test constructor: every test store shares one fixed origin.
    #[cfg(test)]
    pub(crate) fn for_test(root: PathBuf, project: Project) -> Self {
        Self::new(root, project, test_origin())
    }

    pub fn from_config_root(config_root: PathBuf, project: Project, origin: SessionOrigin) -> Self {
        Self::new(config_root, project, origin)
    }

    pub fn origin(&self) -> &SessionOrigin {
        &self.origin
    }

    pub fn project_branch(&self) -> Option<&str> {
        self.project.branch()
    }

    fn project_dir(&self) -> PathBuf {
        self.root.join("sessions").join(self.project.key().as_str())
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
}

#[cfg(test)]
pub(crate) fn test_origin() -> SessionOrigin {
    SessionOrigin::new(
        PathBuf::from("/tmp/projects/miso"),
        PathBuf::from("/tmp/projects/miso"),
    )
    .unwrap()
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
) -> Result<StoredSession, SessionStoreError> {
    let probe = serde_json::from_str::<FormatProbe>(contents)?;
    match probe.format.as_deref().and_then(SessionFormat::from_marker) {
        Some(SessionFormat::V4) => {
            let r = serde_json::from_str::<RawV4Record>(contents)?;
            into_record(
                v4_origin.clone(),
                r.branch,
                r.created_at,
                r.updated_at,
                r.session,
            )
        }
        Some(SessionFormat::V5) => {
            let r = serde_json::from_str::<RawV5Record>(contents)?;
            into_record(r.origin, r.branch, r.created_at, r.updated_at, r.session)
        }
        None => Err(SessionStoreError::UnsupportedFormat {
            found: probe.format,
        }),
    }
}

/// Store policy (not a `Session` rule): a streaming assistant turn with no
/// tool checkpoint is in-flight text and is never a stored state.
fn check_persistable(record: &StoredSession) -> Result<(), SessionStoreError> {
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

/// Test support: rewrites a stored file as a v4 record, with the old format
/// marker and no origin.
#[cfg(test)]
pub(crate) fn downgrade_to_v4(path: &std::path::Path) {
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    value["format"] = serde_json::json!("miso-session-v4");
    value.as_object_mut().unwrap().remove("origin");
    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
}

pub(crate) mod log;
mod lookup;

#[doc(hidden)]
pub use log::{seed_log, seed_record};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod golden_tests;
