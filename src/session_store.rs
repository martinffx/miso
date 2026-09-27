use crate::agent::types::Session;
use crate::project::Project;
use chrono::{DateTime, Utc};
use serde_json::Error as SerdeError;
use std::fs;
use std::io::{self, Write};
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
        match record.session.delegation() {
            Some(metadata) => self.child_session_path(metadata.delegating_session_id, record.id),
            None => self.session_path(record.id),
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
            .filter(|record| record.session.delegation().is_none())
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
            .filter(|record| {
                record
                    .session
                    .delegation()
                    .is_some_and(|metadata| metadata.delegating_session_id == delegating_session_id)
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
        let record = serde_json::from_str::<SessionRecord>(&contents)?;
        if record.id != expected_id {
            return Err(SessionStoreError::Validation(
                "record id must match scanned session id".to_string(),
            ));
        }
        validate_record(&record)?;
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
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        let _ = session.mark_user_turn_ready(turn_id);
        let turn_ids = session.select_ready_user_turns();
        let _ = session.mark_submitting_user_turns_done(&turn_ids);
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
    fn skill_results_round_trip_without_an_installed_package() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("store"), project());
        let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
        value["session"]["turns"][0]["User"]["items"][0] = serde_json::json!({
            "text":"/review @src", "skill_request":{"name":"review", "arguments":"@src"}
        });
        value["session"]["turns"][0]["User"]["tool_items"] = serde_json::json!([{
            "format":"miso-tool-v1", "id":Uuid::new_v4(), "name":"skill", "call_id":"skill_1",
            "provider_item_id":null, "status":"Completed", "input":"{\"name\":\"review\"}",
            "output":{"status":"completed", "code":null, "message":null, "output":{
                "text":"Stored instructions", "data":{"name":"review", "base_directory":"/deleted/skills/review", "arguments":"@src"}
            }}
        }]);
        let record: SessionRecord = serde_json::from_value(value).unwrap();
        store.write(&record).unwrap();
        let replay = store.read(record.id).unwrap();
        assert_eq!(replay.session.turns(), record.session.turns());
        replay.session.validate().unwrap();
    }

    #[test]
    fn todo_storage_preserves_content_order_and_accepts_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        for todos in [
            serde_json::json!([]),
            serde_json::json!([
                {"content": "  Keep full text\n界  ", "status": "done"},
                {"content": "Active", "status": "in_progress"},
                {"content": "Pending", "status": "todo"}
            ]),
            serde_json::json!(
                (0..20)
                    .map(|_| serde_json::json!({
                        "content": "界".repeat(1000), "status": "done"
                    }))
                    .collect::<Vec<_>>()
            ),
        ] {
            let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
            value["session"]["todos"] = todos.clone();
            let record: SessionRecord = serde_json::from_value(value).unwrap();
            store.write(&record).unwrap();
            let restored = store.read(record.id).unwrap();
            assert_eq!(
                serde_json::to_value(restored).unwrap()["session"]["todos"],
                todos
            );
        }
    }

    #[test]
    fn todo_storage_rejects_malformed_present_lists() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        store.write(&record).unwrap();
        for todos in [
            serde_json::json!(null),
            serde_json::json!({}),
            serde_json::json!([{"content": "x"}]),
            serde_json::json!([{"status": "todo"}]),
            serde_json::json!([{"content": "x", "status": "pending"}]),
            serde_json::json!([{"content": "x", "status": "todo", "id": "extra"}]),
            serde_json::json!([{"content": " \n\t\u{2003}", "status": "todo"}]),
            serde_json::json!([{"content": "界".repeat(1001), "status": "todo"}]),
            serde_json::json!(
                (0..21)
                    .map(|_| serde_json::json!({"content": "x", "status": "done"}))
                    .collect::<Vec<_>>()
            ),
            serde_json::json!(
                (0..2)
                    .map(|_| serde_json::json!({"content": "x", "status": "in_progress"}))
                    .collect::<Vec<_>>()
            ),
        ] {
            let mut value = serde_json::to_value(&record).unwrap();
            value["session"]["todos"] = todos.clone();
            fs::write(
                store.session_path(record.id),
                serde_json::to_vec(&value).unwrap(),
            )
            .unwrap();
            assert!(store.read(record.id).is_err(), "accepted {todos}");
        }
    }

    #[test]
    fn malformed_tool_facts_are_rejected_before_recovery_rewrites_records() {
        use crate::agent::session_runtime::{SessionRuntime, StartupSessionMode};
        use crate::tool::{GateRequest, ToolApproval};
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), project());
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call("p", "c", "runtime", "{}")
            .unwrap();
        let mut request = GateRequest::new(json!({}));
        request.approval = Some(ToolApproval {
            title: "approve".into(),
            details: json!({}),
        });
        session.prepare_provider_tool(id, request).unwrap();
        let mut record = session_record(Utc::now());
        record.id = session.id();
        record.session = session;
        store.write(&record).unwrap();
        let path = store.session_path(record.id);
        let baseline = serde_json::to_value(&record).unwrap();
        for (status, field, value) in [
            ("AwaitingApproval", "approval", json!(null)),
            ("Approved", "canonical_arguments", json!(null)),
            ("Running", "canonical_arguments", json!(null)),
            (
                "Failed",
                "output",
                json!({"status":"failed","output":{"text":"success","data":null,"ui":null,"source_sha256":null},"code":"failed","message":"failure"}),
            ),
            (
                "Completed",
                "output",
                json!({"status":"completed","output":{"text":"done","data":null,"ui":null,"source_sha256":null},"code":"unexpected","message":null}),
            ),
            (
                "Denied",
                "output",
                json!({"status":"denied","output":null,"code":null,"message":null}),
            ),
            (
                "Cancelled",
                "output",
                json!({"status":"cancelled","output":null,"code":"unexpected","message":null}),
            ),
            (
                "Interrupted",
                "output",
                json!({"status":"interrupted","output":null,"code":null,"message":"unexpected"}),
            ),
        ] {
            let mut malformed = baseline.clone();
            let tool = &mut malformed["session"]["turns"][0]["Assistant"]["items"][0]["Tool"];
            assert!(tool.is_object());
            tool["status"] = json!(status);
            tool[field] = value;
            let bytes = serde_json::to_vec(&malformed).unwrap();
            fs::write(&path, &bytes).unwrap();
            assert!(store.read(record.id).is_err(), "{status}, {field}");
            assert!(store.latest().is_err());
            assert!(
                SessionRuntime::start(store.clone(), StartupSessionMode::Resume(record.id))
                    .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn todo_storage_defaults_missing_field_to_empty() {
        let mut value = serde_json::to_value(session_record(Utc::now())).unwrap();
        value["session"].as_object_mut().unwrap().remove("todos");
        let record: SessionRecord = serde_json::from_value(value).unwrap();
        assert_eq!(
            serde_json::to_value(record).unwrap()["session"]["todos"],
            serde_json::json!([])
        );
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
    fn session_record_deserializes_legacy_user_turns_without_tool_items() {
        let now = Utc::now();
        let record: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "branch": null,
            "created_at": now,
            "updated_at": now,
            "session": {
                "id": Uuid::new_v4(),
                "turns": [{
                    "User": {
                        "id": Uuid::new_v4(),
                        "started_at": now,
                        "ended_at": now,
                        "items": [{ "text": "hello" }],
                        "status": "Done"
                    }
                }]
            }
        }))
        .unwrap();

        let Turn::User(user) = &record.session.turns()[0] else {
            panic!("expected user turn");
        };
        assert!(user.tool_items().is_empty());
    }

    #[test]
    fn explicit_and_latest_loading_reject_legacy_tools_without_rewriting_records() {
        for status in ["Pending", "Completed"] {
            let dir = tempfile::tempdir().unwrap();
            let store = SessionStore::new(dir.path().into(), project());
            let mut record = session_record(Utc::now());
            record.session.start_assistant_turn();
            record
                .session
                .append_provider_tool_call("p", "c", "retired_tool", "{}")
                .unwrap();
            store.write(&record).unwrap();
            let path = store.session_path(record.id);
            let mut value = serde_json::to_value(&record).unwrap();
            let turns = value["session"]["turns"].as_array_mut().unwrap();
            let tool = &mut turns.last_mut().unwrap()["Assistant"]["items"][0]["Tool"];
            tool.as_object_mut().unwrap().remove("format");
            tool["status"] = serde_json::json!(status);
            let legacy = serde_json::to_vec(&value).unwrap();
            fs::write(&path, &legacy).unwrap();
            assert!(
                store
                    .read(record.id)
                    .unwrap_err()
                    .to_string()
                    .contains("format")
            );
            assert!(store.latest().unwrap_err().to_string().contains("format"));
            assert_eq!(fs::read(path).unwrap(), legacy);
        }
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
    fn read_reports_missing_session_files_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        store.write(&record).unwrap();

        assert!(matches!(
            store.read(Uuid::new_v4()),
            Err(SessionStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn read_reports_missing_project_directory_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("missing").join("root"), project());

        assert!(matches!(
            store.read(Uuid::new_v4()),
            Err(SessionStoreError::NotFound { .. })
        ));
    }

    #[test]
    fn session_store_creates_parent_directories_as_needed() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("missing").join("root"), project());
        let record = session_record(Utc::now());

        store.write(&record).unwrap();

        assert!(store.session_path(record.id).exists());
    }

    #[cfg(unix)]
    #[test]
    fn session_store_repairs_private_unix_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());
        let record = session_record(Utc::now());

        store.write(&record).unwrap();

        let path = store.session_path(record.id);
        let project_dir = path.parent().unwrap();
        assert_eq!(
            fs::metadata(project_dir).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
            0o600
        );

        fs::set_permissions(project_dir, fs::Permissions::from_mode(0o4700)).unwrap();
        fs::set_permissions(
            store.session_path(record.id),
            fs::Permissions::from_mode(0o4600),
        )
        .unwrap();

        store.read(record.id).unwrap();

        assert_eq!(
            fs::metadata(project_dir).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::metadata(store.session_path(record.id))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn repair_private_file_leaves_compliant_mode_metadata_unchanged() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::time::Duration;

        let file = tempfile::NamedTempFile::new().unwrap();
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o600)).unwrap();
        let before = fs::metadata(file.path()).unwrap();

        std::thread::sleep(Duration::from_millis(10));
        repair_private_file(file.path()).unwrap();

        let after = fs::metadata(file.path()).unwrap();
        assert_eq!(
            (before.ctime(), before.ctime_nsec()),
            (after.ctime(), after.ctime_nsec())
        );
    }

    #[cfg(not(unix))]
    #[test]
    fn latest_returns_none_when_project_directory_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());

        assert_eq!(store.latest().unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn read_rejects_symlinked_session_files_without_repairing_the_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());
        let record = session_record(Utc::now());
        let target = dir.path().join("target.json");
        fs::write(&target, serde_json::to_string_pretty(&record).unwrap()).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let path = store.session_path(record.id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(&target, &path).unwrap();

        assert!(matches!(
            store.read(record.id),
            Err(SessionStoreError::Io(_))
        ));
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[cfg(unix)]
    #[test]
    fn latest_rejects_symlinked_project_directories_without_repairing_the_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());
        let record = session_record(Utc::now());
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(
            target.join(format!("{}.json", record.id)),
            serde_json::to_string_pretty(&record).unwrap(),
        )
        .unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        let project_dir = store
            .session_path(record.id)
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(project_dir.parent().unwrap()).unwrap();
        symlink(&target, project_dir).unwrap();

        assert!(matches!(store.latest(), Err(SessionStoreError::Io(_))));
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[cfg(unix)]
    #[test]
    fn latest_rejects_symlinked_session_files_without_repairing_the_target() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());
        let record = session_record(Utc::now());
        let target = dir.path().join("target.json");
        fs::write(&target, serde_json::to_string_pretty(&record).unwrap()).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let path = store.session_path(record.id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&target, path).unwrap();

        assert!(matches!(store.latest(), Err(SessionStoreError::Io(_))));
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_rejects_existing_symlinked_session_files() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());
        let record = session_record(Utc::now());
        let target = dir.path().join("target.json");
        fs::write(&target, "original").unwrap();
        let path = store.session_path(record.id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(&target, &path).unwrap();

        assert!(matches!(
            store.write(&record),
            Err(SessionStoreError::Io(_))
        ));
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn latest_returns_none_when_project_directory_is_missing_on_unix() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().join("root"), project());

        assert_eq!(store.latest().unwrap(), None);
    }

    #[test]
    fn write_replaces_records_without_leaving_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        let mut replacement = record.clone();
        replacement.branch = Some("feat/replaced-session".to_string());
        replacement.updated_at += Duration::seconds(10);

        store.write(&record).unwrap();
        store.write(&replacement).unwrap();

        assert_eq!(store.read(record.id).unwrap(), replacement);
        let entries = std::fs::read_dir(store.session_path(record.id).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec![format!("{}.json", record.id)]);
    }

    #[test]
    fn write_removes_staged_file_when_persist_fails_before_commit() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        let path = store.session_path(record.id);
        fs::create_dir_all(&path).unwrap();

        assert!(matches!(
            store.write(&record),
            Err(SessionStoreError::Io(_))
        ));

        let entries = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec![format!("{}.json", record.id)]);
    }

    #[test]
    fn write_keeps_existing_record_when_validation_fails_before_commit() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let record = session_record(Utc::now());
        let mut invalid = record.clone();
        let now = Utc::now();
        invalid.session.turns.extend([
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![],
                tool_items: vec![],
                status: UserTurnStatus::Pending,
            }),
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![],
                tool_items: vec![],
                status: UserTurnStatus::Pending,
            }),
        ]);

        store.write(&record).unwrap();
        assert!(matches!(
            store.write(&invalid),
            Err(SessionStoreError::Validation(_))
        ));

        assert_eq!(store.read(record.id).unwrap(), record);
        let entries = fs::read_dir(store.session_path(record.id).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec![format!("{}.json", record.id)]);
    }

    #[test]
    fn write_io_errors_do_not_claim_the_store_was_being_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("not-a-directory");
        fs::write(&root, "file").unwrap();
        let store = SessionStore::new(root, project());

        let err = store.write(&session_record(Utc::now())).unwrap_err();

        assert!(err.to_string().starts_with("session store I/O error:"));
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
        let turn_id = session.create_pending_user_turn(UserMessage::new("hello"));
        let _ = session.mark_user_turn_ready(turn_id);
        let _ = session.select_ready_user_turns();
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
                    tool_items: vec![],
                    status: UserTurnStatus::Pending,
                }),
                Turn::User(UserTurn {
                    id: Uuid::new_v4(),
                    started_at: now,
                    ended_at: now,
                    items: vec![],
                    tool_items: vec![],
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

    fn delegated_session(parent: Uuid) -> Session {
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        Session {
            delegation: Some(Box::new(DelegationMetadata {
                delegating_session_id: parent,
                spawn_tool_call_id: "spawn-1".into(),
                definition: "general".into(),
                color: None,
                assignment: DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect the code".into(),
                },
                label: "Inspection".into(),
                outcome: None,
            })),
            ..Session::default()
        }
    }

    #[test]
    fn children_skips_unreadable_siblings_and_keeps_valid_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let parent = Uuid::new_v4();
        let now = Utc::now();
        let session = delegated_session(parent);
        let child = SessionRecord {
            id: session.id(),
            branch: None,
            created_at: now,
            updated_at: now,
            session,
        };
        store.write(&child).unwrap();

        // A corrupt file inside this parent's own children/ directory (a true
        // sibling under the new nested layout) must be skipped, not fail the scan.
        let corrupt_child_path = store.child_session_path(parent, Uuid::new_v4());
        std::fs::write(&corrupt_child_path, "{not-json").unwrap();

        let children = store.children(parent).unwrap();

        assert_eq!(children, vec![child.clone()]);

        // A corrupt file at the flat, root-level layout is a completely separate
        // namespace now and must not affect children() at all.
        let corrupt_root_path = store.session_path(Uuid::new_v4());
        std::fs::write(&corrupt_root_path, "{not-json").unwrap();
        assert_eq!(store.children(parent).unwrap(), vec![child]);

        // roots()/latest() must stay strict: a corrupt root-level file still fails
        // them, but a corrupt file nested under some other root's children/
        // directory must never reach this flat scan at all.
        assert!(store.latest().is_err());
    }

    #[test]
    fn children_are_isolated_per_root_and_unaffected_by_other_roots_children() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().to_path_buf(), project());
        let root_a = Uuid::new_v4();
        let root_b = Uuid::new_v4();
        let now = Utc::now();

        let session_a = delegated_session(root_a);
        let child_a = SessionRecord {
            id: session_a.id(),
            branch: None,
            created_at: now,
            updated_at: now,
            session: session_a,
        };
        store.write(&child_a).unwrap();

        let session_b = delegated_session(root_b);
        let child_b = SessionRecord {
            id: session_b.id(),
            branch: None,
            created_at: now,
            updated_at: now,
            session: session_b,
        };
        store.write(&child_b).unwrap();

        // Each root only ever sees its own children.
        assert_eq!(store.children(root_a).unwrap(), vec![child_a.clone()]);
        assert_eq!(store.children(root_b).unwrap(), vec![child_b.clone()]);

        // A corrupt file under root_b's own children/ directory must not affect
        // root_a's scan at all: children() only ever reads root_a's subdirectory.
        let corrupt_under_b = store.child_session_path(root_b, Uuid::new_v4());
        std::fs::write(&corrupt_under_b, "{not-json").unwrap();
        assert_eq!(store.children(root_a).unwrap(), vec![child_a]);
        // root_b's own scan still tolerates its own corrupt sibling.
        assert_eq!(store.children(root_b).unwrap(), vec![child_b]);
    }
}
