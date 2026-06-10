use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AuthRecord {
    #[serde(rename = "oauth")]
    OAuth {
        access: String,
        refresh: String,
        expires: u64,
        #[serde(default)]
        account_id: Option<String>,
    },
    #[serde(rename = "api_key")]
    ApiKey {
        key: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuthStore {
    records: BTreeMap<String, AuthRecord>,
}

impl AuthStore {
    pub fn load_from<P: AsRef<Path>>(path: P) -> Result<Self, AuthError> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Self::default());
        }

        let contents = fs::read_to_string(path)
            .map_err(|err| AuthError::Read(path.to_path_buf(), err))?;
        serde_json::from_str(&contents).map_err(|err| AuthError::Parse(path.to_path_buf(), err))
    }

    pub fn write_to<P: AsRef<Path>>(&self, path: P) -> Result<(), AuthError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| AuthError::Write(parent.to_path_buf(), err))?;
        }

        let contents = serde_json::to_string_pretty(self)
            .map_err(|err| AuthError::Parse(path.to_path_buf(), err))?;

        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;

            let mut file = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map_err(|err| AuthError::Write(path.to_path_buf(), err))?;
            file.write_all(contents.as_bytes())
                .map_err(|err| AuthError::Write(path.to_path_buf(), err))?;
            return Ok(());
        }

        #[cfg(not(unix))]
        {
            fs::write(path, contents).map_err(|err| AuthError::Write(path.to_path_buf(), err))
        }
    }
}

#[derive(Debug)]
pub enum AuthError {
    Read(std::path::PathBuf, std::io::Error),
    Parse(std::path::PathBuf, serde_json::Error),
    Write(std::path::PathBuf, std::io::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Read(path, err) => {
                write!(f, "Failed to read auth store {}: {}", path.display(), err)
            }
            AuthError::Parse(path, err) => {
                write!(f, "Failed to parse auth store {}: {}", path.display(), err)
            }
            AuthError::Write(path, err) => {
                write!(f, "Failed to write auth store {}: {}", path.display(), err)
            }
        }
    }
}

impl std::error::Error for AuthError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn auth_store_decodes_valid_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        fs::write(
            &path,
            r#"{
  "openai": {
    "type": "oauth",
    "access": "access-token",
    "refresh": "refresh-token",
    "expires": 42,
    "account_id": "acct-123"
  },
  "openrouter": {
    "type": "api_key",
    "key": "sk-or-123"
  }
}"#,
        )
        .unwrap();

        let store = AuthStore::load_from(&path).unwrap();

        assert_eq!(
            store.records.get("openai"),
            Some(&AuthRecord::OAuth {
                access: "access-token".to_string(),
                refresh: "refresh-token".to_string(),
                expires: 42,
                account_id: Some("acct-123".to_string()),
            })
        );
        assert_eq!(
            store.records.get("openrouter"),
            Some(&AuthRecord::ApiKey {
                key: "sk-or-123".to_string(),
            })
        );
    }

    #[test]
    fn missing_auth_store_reads_as_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");

        let store = AuthStore::load_from(&path).unwrap();

        assert!(store.records.is_empty());
    }

    #[test]
    fn invalid_auth_store_json_returns_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        fs::write(&path, "{not-json").unwrap();

        let err = AuthStore::load_from(&path).unwrap_err();

        assert!(matches!(err, AuthError::Parse(_, _)));
    }

    #[test]
    fn auth_store_write_uses_0600_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let mut store = AuthStore::default();
        store.records.insert(
            "openrouter".to_string(),
            AuthRecord::ApiKey {
                key: "sk-or-123".to_string(),
            },
        );

        store.write_to(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
