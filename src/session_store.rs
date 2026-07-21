use crate::agent::types::Session;
use crate::project::Project;
use chrono::{DateTime, Utc};
use serde_json::Error as SerdeError;
use std::fs;
use std::io;
use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionRecord {
    pub id: Uuid,
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub session: Session,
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

    pub fn write(&self, record: &SessionRecord) -> Result<(), SessionStoreError> {
        validate_record(record)?;
        let path = self.session_path(record.id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(record)?;
        fs::write(path, json)?;
        Ok(())
    }

    pub fn read(&self, session_id: Uuid) -> Result<SessionRecord, SessionStoreError> {
        let path = self.session_path(session_id);
        let contents = fs::read_to_string(&path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => SessionStoreError::NotFound {
                session_id,
                project_key: self.project.key().as_str().to_string(),
            },
            _ => SessionStoreError::Io(err),
        })?;
        let record = serde_json::from_str::<SessionRecord>(&contents)?;
        if record.id != session_id {
            return Err(SessionStoreError::Validation(
                "record id must match requested session id".to_string(),
            ));
        }
        validate_record(&record)?;
        Ok(record)
    }

    pub fn latest(&self) -> Result<Option<SessionRecord>, SessionStoreError> {
        let dir = self.project_dir();
        if !dir.exists() {
            return Ok(None);
        }

        let mut latest: Option<SessionRecord> = None;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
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
            let contents = fs::read_to_string(entry.path())?;
            let record = serde_json::from_str::<SessionRecord>(&contents)?;
            if record.id != expected_id {
                return Err(SessionStoreError::Validation(
                    "record id must match scanned session id".to_string(),
                ));
            }
            validate_record(&record)?;
            if latest
                .as_ref()
                .is_none_or(|current| record.updated_at > current.updated_at)
            {
                latest = Some(record);
            }
        }

        Ok(latest)
    }

    fn project_dir(&self) -> PathBuf {
        self.root.join("sessions").join(self.project.key().as_str())
    }
}

#[derive(Debug, Error)]
pub enum SessionStoreError {
    #[error("failed to read session store: {0}")]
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

fn validate_record(record: &SessionRecord) -> Result<(), SessionStoreError> {
    if record.id != record.session.id() {
        return Err(SessionStoreError::Validation(
            "record id must match session id".to_string(),
        ));
    }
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
    record
        .session
        .validate()
        .map_err(|err| SessionStoreError::Validation(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{Turn, UserMessage, UserTurn, UserTurnStatus};
    use chrono::Duration;
    use std::path::Path;

    fn session_record(updated_at: DateTime<Utc>) -> SessionRecord {
        let created_at = updated_at - Duration::seconds(5);
        let mut session = Session::default();
        session.create_submitting_user_turn(UserMessage::new("hello"));
        let _ = session.mark_submitting_user_turn_done();
        session.start_assistant_turn();
        session.append_response_text("world");
        session.finalize_assistant_turn().unwrap();

        SessionRecord {
            id: session.id(),
            branch: Some("feat/session-storage".to_string()),
            created_at,
            updated_at,
            session,
        }
    }

    fn project() -> Project {
        Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
    }

    #[test]
    fn session_store_resolves_paths_under_config_home() {
        let store = SessionStore::from_config_root(PathBuf::from("/tmp/xdg/miso"), project());
        let path = store.session_path(Uuid::nil());

        assert_eq!(
            path,
            PathBuf::from(format!(
                "/tmp/xdg/miso/sessions/{}/{}.json",
                project().key().as_str(),
                Uuid::nil()
            ))
        );
    }

    #[test]
    fn session_record_json_round_trips_with_metadata_and_session_content() {
        let record = session_record(Utc::now());

        let json = serde_json::to_string(&record).unwrap();
        let round_trip: SessionRecord = serde_json::from_str(&json).unwrap();

        assert_eq!(round_trip, record);
    }

    #[test]
    fn latest_session_lookup_uses_updated_at_rather_than_filesystem_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let older = session_record(Utc::now());
        let newer = session_record(Utc::now() + Duration::seconds(10));

        store.write(&newer).unwrap();
        store.write(&older).unwrap();

        let latest = store.latest().unwrap().unwrap();
        assert_eq!(latest.id, newer.id);
    }

    #[test]
    fn resume_lookup_requires_exact_full_uuid_within_one_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        store.write(&record).unwrap();

        let loaded = store.read(record.id).unwrap();
        assert_eq!(loaded.id, record.id);
        assert!(store.read(Uuid::new_v4()).is_err());
    }

    #[test]
    fn session_store_creates_parent_directories_as_needed() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("missing").join("root"), project());
        let record = session_record(Utc::now());

        store.write(&record).unwrap();

        assert!(store.session_path(record.id).exists());
    }

    #[test]
    fn read_rejects_record_id_mismatch_with_requested_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        let mismatched_path = store.session_path(Uuid::new_v4());
        std::fs::create_dir_all(mismatched_path.parent().unwrap()).unwrap();
        std::fs::write(
            &mismatched_path,
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();

        let err = store
            .read(Uuid::parse_str(mismatched_path.file_stem().unwrap().to_str().unwrap()).unwrap())
            .unwrap_err();

        assert!(matches!(err, SessionStoreError::Validation(_)));
    }

    #[test]
    fn read_rejects_streaming_assistant_turns_in_stored_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut session = Session::default();
        let _ = session.create_submitting_user_turn(UserMessage::new("hello"));
        session.start_assistant_turn();
        session.append_response_text("partial");
        let record = SessionRecord {
            id: session.id(),
            branch: Some("feat/session-storage".to_string()),
            created_at: Utc::now() - Duration::seconds(5),
            updated_at: Utc::now(),
            session,
        };
        let path = store.session_path(record.id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&record).unwrap()).unwrap();

        let err = store.read(record.id).unwrap_err();

        assert!(matches!(err, SessionStoreError::Validation(_)));
    }

    #[test]
    fn write_accepts_streaming_assistant_turn_with_a_tool_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let mut session = Session::default();
        session.start_assistant_turn();
        session
            .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
            .unwrap();
        let record = SessionRecord {
            id: session.id(),
            branch: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            session,
        };

        store.write(&record).unwrap();
        assert_eq!(store.read(record.id).unwrap(), record);
    }

    #[test]
    fn write_rejects_multiple_pending_user_turns() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let now = Utc::now();
        let session = Session {
            turns: vec![
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    status: UserTurnStatus::Pending,
                }),
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    status: UserTurnStatus::Pending,
                }),
            ],
            ..Session::default()
        };
        let record = SessionRecord {
            id: session.id(),
            branch: Some("feat/session-storage".to_string()),
            created_at: now - Duration::seconds(5),
            updated_at: now,
            session,
        };

        let err = store.write(&record).unwrap_err();

        assert!(matches!(err, SessionStoreError::Validation(_)));
    }

    #[test]
    fn latest_fails_on_invalid_records_and_filename_mismatches() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let valid = session_record(Utc::now());
        store.write(&valid).unwrap();

        let mismatched = session_record(Utc::now() + Duration::seconds(10));
        let mismatched_path = store.session_path(Uuid::new_v4());
        std::fs::create_dir_all(mismatched_path.parent().unwrap()).unwrap();
        std::fs::write(
            &mismatched_path,
            serde_json::to_string_pretty(&mismatched).unwrap(),
        )
        .unwrap();

        let invalid_path = store.session_path(Uuid::new_v4());
        std::fs::write(&invalid_path, "{not-json").unwrap();

        let err = store.latest().unwrap_err();

        assert!(matches!(
            err,
            SessionStoreError::Validation(_) | SessionStoreError::Parse(_)
        ));
    }
}
