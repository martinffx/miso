//! Saving one setting to `miso.toml` without disturbing its comments or layout.

use super::{ConfigError, Setting, default_config_toml};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use toml_edit::{DocumentMut, Item, Table, value};

/// The `miso.toml` the Agent saves settings to.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Re-reads the file, applies `setting` and replaces the file atomically. A symlink is
    /// resolved first so the link survives; a missing file starts from the default template.
    pub fn save(&self, setting: &Setting) -> Result<(), ConfigError> {
        let read_err = |e| ConfigError::ReadError(self.path.clone(), e);
        let write_err = |e| ConfigError::WriteError(self.path.clone(), e);
        let target = match fs::canonicalize(&self.path) {
            Ok(resolved) => resolved,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.path.clone(),
            Err(e) => return Err(read_err(e)),
        };
        let current = match fs::read_to_string(&target) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => default_config_toml().to_owned(),
            Err(e) => return Err(read_err(e)),
        };
        let updated = set(&current, setting).map_err(|e| match e {
            ConfigError::ParseError(_, source) => {
                ConfigError::ParseError(self.path.clone(), source)
            }
            other => other,
        })?;
        let dir = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), PathBuf::from);
        fs::create_dir_all(&dir).map_err(write_err)?;
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(write_err)?;
        temp.write_all(updated.as_bytes()).map_err(write_err)?;
        // Keep the existing file's permissions; a new file gets the same ones `fs::write` gives.
        if let Ok(meta) = fs::metadata(&target) {
            fs::set_permissions(temp.path(), meta.permissions()).map_err(write_err)?;
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o644))
                    .map_err(write_err)?;
            }
        }
        temp.persist(&target).map_err(|e| write_err(e.error))?;
        Ok(())
    }
}

/// Sets `key` to `new`, keeping the old value's surrounding whitespace and trailing comment.
fn assign(table: &mut Table, key: &str, new: impl Into<toml_edit::Value>) {
    match table.get_mut(key) {
        Some(item) => replace_value(item, new),
        None => {
            table.insert(key, value(new));
        }
    }
}

fn replace_value(item: &mut Item, new: impl Into<toml_edit::Value>) {
    let mut new = new.into();
    if let Some(old) = item.as_value() {
        *new.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(new);
}

/// Applies `setting` to the TOML text `doc`, keeping comments and key order. The error's path is
/// empty; `ConfigFile::save` fills it in.
pub fn set(doc: &str, setting: &Setting) -> Result<String, ConfigError> {
    // Report parse failures in the same type `Config::load` does.
    doc.parse::<toml::Table>()
        .map_err(|e| ConfigError::ParseError(PathBuf::new(), e))?;
    let mut parsed: DocumentMut = doc
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Validation(e.to_string()))?;
    let root = parsed.as_table_mut();
    match setting {
        Setting::Theme(v) => assign(root, "theme", v.as_str()),
        Setting::Model(v) => {
            assign(root, "model", v.to_string());
            root.remove("provider");
        }
        Setting::Mode(v) => assign(root, "mode", v.as_str()),
        Setting::ReasoningEffort(Some(effort)) => {
            let text = toml::Value::try_from(effort)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            assign(root, "reasoning_effort", text);
        }
        Setting::ReasoningEffort(None) => {
            root.remove("reasoning_effort");
        }
        Setting::LogLevel(v) => assign(root, "log_level", v.as_str()),
        Setting::MaxConcurrentAgents(n) => {
            let agents = root
                .entry("agents")
                .or_insert_with(|| Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or_else(|| ConfigError::Validation("`agents` must be a table".into()))?;
            let n = i64::try_from(n.get()).unwrap_or(i64::MAX);
            match agents.get_mut("max_concurrent") {
                Some(item) => replace_value(item, n),
                None => {
                    agents.insert("max_concurrent", value(n));
                }
            }
        }
    }
    Ok(parsed.to_string())
}
