//! Saving one setting to `miso.toml` without disturbing its comments or layout.

use super::{
    ConfigError, ModelNames, ProviderTable, SavedDefaults, Setting, TrustKey, default_config_toml,
    known_model_provider,
};
use crate::agent::mcp_permissions::ServerName;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{Decor, DocumentMut, InlineTable, Item, Table, value};

/// Re-reads the file at `path`, applies `setting`, replaces the file atomically and returns the
/// Saved Defaults read back from the new text. A symlink is resolved first so the link survives,
/// even a dangling one; a missing file starts from the default template. `off` are the servers that
/// were off before; those the file has no valid entry for stay off, except the one this save
/// enables. The one it disables joins them, so a server with no entry is off until `/restart`.
pub fn save(
    path: &Path,
    setting: &Setting,
    providers: &ProviderTable,
    model_names: &ModelNames,
    off: &HashSet<ServerName>,
) -> Result<SavedDefaults, ConfigError> {
    let read_err = |e| ConfigError::ReadError(path.to_path_buf(), e);
    let write_err = |e| ConfigError::WriteError(path.to_path_buf(), e);
    let target = resolve_target(path).map_err(read_err)?;
    let existing = fs::metadata(&target).ok();
    if existing
        .as_ref()
        .is_some_and(|m| m.permissions().readonly())
    {
        return Err(write_err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the config file is read-only",
        )));
    }
    let current = match fs::read_to_string(&target) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => default_config_toml().to_owned(),
        Err(e) => return Err(read_err(e)),
    };
    let updated = set(&current, setting).map_err(|e| match e {
        ConfigError::ParseError(_, source) => ConfigError::ParseError(path.to_path_buf(), source),
        other => other,
    })?;
    let table = updated
        .parse::<toml::Table>()
        .map_err(|e| ConfigError::ParseError(path.to_path_buf(), e.into()))?;
    if let Setting::DecisionModel(Some(model)) = setting {
        known_model_provider(model, providers).map_err(ConfigError::Validation)?;
    }
    let mut off = off.clone();
    match setting {
        Setting::McpServerEnabled(name, true) => drop(off.remove(name)),
        Setting::McpServerEnabled(name, false) => drop(off.insert(name.clone())),
        _ => {}
    }
    let saved = SavedDefaults::from_file(&table, providers, model_names).keeping_off(&table, &off);
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    fs::create_dir_all(&dir).map_err(write_err)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(write_err)?;
    temp.write_all(updated.as_bytes()).map_err(write_err)?;
    match existing {
        Some(meta) => fs::set_permissions(temp.path(), meta.permissions()).map_err(write_err)?,
        None => set_new_file_permissions(temp.path()).map_err(write_err)?,
    }
    temp.as_file().sync_all().map_err(write_err)?;
    temp.persist(&target).map_err(|e| write_err(e.error))?;
    Ok(saved)
}

/// The file to write: the symlink's target, even when it does not exist yet, else `path`.
fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(resolved),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(path)?;
                Ok(path
                    .parent()
                    .map_or(link.clone(), |parent| parent.join(&link)))
            }
            _ => Ok(path.to_path_buf()),
        },
        Err(e) => Err(e),
    }
}

/// Gives a new file the permissions `fs::write` would: 0o666 minus the umask. The temp file is
/// created 0o600, so a plain `chmod` cannot know the umask; a probe file created beside it does.
fn set_new_file_permissions(temp: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let probe = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(temp.parent().unwrap_or_else(|| Path::new(".")))?;
        let mode = probe.as_file().metadata()?.permissions().mode();
        fs::set_permissions(temp, fs::Permissions::from_mode(mode & 0o777))
    }
    #[cfg(not(unix))]
    {
        let _ = temp;
        Ok(())
    }
}

/// Removes `key` from the root, moving the comment lines above it onto the next item (or the
/// document's trailing text when it was last) so they are not lost with the key.
fn remove_keeping_comments(doc: &mut DocumentMut, key: &str) {
    let prefix = doc
        .as_table()
        .key(key)
        .and_then(|k| k.leaf_decor().prefix())
        .and_then(|p| p.as_str())
        .unwrap_or_default()
        .to_owned();
    let next = doc
        .as_table()
        .iter()
        .map(|(k, _)| k.to_owned())
        .skip_while(|k| k != key)
        .nth(1);
    doc.as_table_mut().remove(key);
    if prefix.trim().is_empty() {
        return;
    }
    let prepend = |decor: &mut Decor| {
        let rest = decor.prefix().and_then(|p| p.as_str()).unwrap_or_default();
        decor.set_prefix(format!("{prefix}{rest}"));
    };
    let root = doc.as_table_mut();
    match next {
        Some(next) if root.get(&next).is_some_and(Item::is_table) => {
            if let Some(table) = root.get_mut(&next).and_then(Item::as_table_mut) {
                prepend(table.decor_mut());
            }
        }
        Some(next) => {
            if let Some(mut k) = root.key_mut(&next) {
                prepend(k.leaf_decor_mut());
            }
        }
        None => {
            let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
            doc.set_trailing(format!("{prefix}{trailing}"));
        }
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

/// Sets `key` in the nested table at `path`, creating missing tables.
fn assign_in(
    root: &mut Table,
    path: &[&str],
    key: &str,
    new: impl Into<toml_edit::Value>,
) -> Result<(), ConfigError> {
    let mut table: &mut dyn toml_edit::TableLike = root;
    for name in path {
        table = table
            .entry(name)
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or_else(|| ConfigError::Validation(format!("`{name}` must be a table")))?;
    }
    match table.get_mut(key) {
        Some(item) => replace_value(item, new),
        None => {
            table.insert(key, value(new));
        }
    }
    Ok(())
}

fn too_large(name: &str) -> ConfigError {
    ConfigError::Validation(format!("`{name}` is too large"))
}

fn int(n: usize) -> Result<i64, ConfigError> {
    i64::try_from(n).map_err(|_| too_large("value"))
}

fn array(items: &[String]) -> toml_edit::Array {
    items.iter().map(String::as_str).collect()
}

fn replace_value(item: &mut Item, new: impl Into<toml_edit::Value>) {
    let mut new = new.into();
    if let Some(old) = item.as_value() {
        *new.decor_mut() = old.decor().clone();
    }
    *item = Item::Value(new);
}

/// Sets `key` in a root's `[projects."<root>"]` table. `projects` stays implicit so only that
/// table is written.
fn assign_in_project(
    root: &mut Table,
    project: &TrustKey,
    key: &str,
    new: impl Into<toml_edit::Value>,
) -> Result<(), ConfigError> {
    if root.get("projects").is_none() {
        let mut projects = Table::new();
        projects.set_implicit(true);
        root.insert("projects", Item::Table(projects));
    }
    assign_in(root, &["projects", project.as_str()], key, new)
}

/// A server's entry: a table, a dotted table or an inline table. None when the file has none.
fn server_entry<'a>(root: &'a mut Table, name: &str) -> Option<&'a mut Item> {
    root.get_mut("mcp")
        .and_then(|mcp| mcp.get_mut("servers"))
        .and_then(|servers| servers.get_mut(name))
        .filter(|entry| entry.is_table_like())
}

/// Removes `enabled` from a server's entry, which may be a table or an inline table. The comment
/// lines above it move to the next key, or to the entry's own header when it was the last key or the
/// next key is dotted, so they stay with their server. A comment on the same line as the key is dropped with it. A server
/// that is not in the file has nothing to remove.
fn enable_server(root: &mut Table, name: &str) {
    let Some(item) = server_entry(root, name) else {
        return;
    };
    let Some(entry) = item.as_table_like_mut() else {
        return;
    };
    let prefix = entry
        .get_key_value("enabled")
        .and_then(|(key, _)| key.leaf_decor().prefix())
        .and_then(|prefix| prefix.as_str())
        .unwrap_or_default()
        .to_owned();
    // A dotted key prints only its last part's decor, so a comment moved onto it would be lost.
    let next = entry
        .iter()
        .skip_while(|(key, _)| *key != "enabled")
        .nth(1)
        .filter(|(_, value)| !value.as_table_like().is_some_and(|t| t.is_dotted()))
        .map(|(key, _)| key.to_owned());
    entry.remove("enabled");
    if prefix.trim().is_empty() {
        return;
    }
    if let Some(mut key) = next.and_then(|next| entry.key_mut(&next)) {
        let rest = key
            .leaf_decor()
            .prefix()
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        let joined = format!("{prefix}{rest}");
        key.leaf_decor_mut().set_prefix(joined);
    } else if let Some(table) = item.as_table_mut() {
        let decor = table.decor_mut();
        let head = decor.prefix().and_then(|p| p.as_str()).unwrap_or_default();
        let joined = format!("{head}{prefix}");
        decor.set_prefix(joined);
    }
}

/// Applies `setting` to the TOML text `doc`, keeping comments and key order. The error's path is
/// empty; `save` fills it in.
pub fn set(doc: &str, setting: &Setting) -> Result<String, ConfigError> {
    let mut parsed: DocumentMut = doc
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::ParseError(PathBuf::new(), e.into()))?;
    let root = parsed.as_table_mut();
    match setting {
        Setting::Theme(v) => assign(root, "theme", v.as_str()),
        Setting::Model(v) => {
            assign(root, "model", v.to_string());
            remove_keeping_comments(&mut parsed, "provider");
        }
        Setting::Mode(v) => assign(root, "mode", v.as_str()),
        Setting::ReasoningEffort(Some(effort)) => assign(root, "reasoning_effort", effort.as_str()),
        Setting::ReasoningEffort(None) => remove_keeping_comments(&mut parsed, "reasoning_effort"),
        Setting::LogLevel(v) => assign(root, "log_level", v.as_str()),
        Setting::MaxConcurrentAgents(n) => {
            assign_in(root, &["agents"], "max_concurrent", int(n.get())?)?;
        }
        Setting::GitTimeout(n) => {
            let n =
                i64::try_from(n.get()).map_err(|_| too_large("file_reference_git_timeout_ms"))?;
            assign(root, "file_reference_git_timeout_ms", n);
        }
        Setting::ToolLimit(limit, n) => {
            assign_in(root, &["tools", "limits"], limit.as_str(), int(n.get())?)?;
        }
        Setting::ShellRules(rules) => assign_in(root, &["permissions"], "shell", array(rules))?,
        Setting::ReadRoots(roots) => assign_in(root, &["permissions"], "read_roots", array(roots))?,
        Setting::DecisionModel(Some(id)) => assign(root, "decision_model", id.to_string()),
        Setting::DecisionModel(None) => remove_keeping_comments(&mut parsed, "decision_model"),
        Setting::AutoApproval(enabled) => assign(root, "auto_approval", *enabled),
        Setting::SandboxMode(mode) => assign_in(root, &["sandbox"], "mode", mode.as_str())?,
        Setting::ProjectTrust(key, trust) => {
            assign_in_project(root, key, "trust", trust.as_str())?;
        }
        Setting::ProjectServers(key, decision) => {
            let mut entry = InlineTable::new();
            entry.insert("decision", decision.answer.as_str().into());
            entry.insert("sha256", String::from(decision.hash).into());
            assign_in_project(root, key, "mcp_json", entry)?;
        }
        // An entry with only `enabled` would be broken, and would take the name from a repo's server.
        Setting::McpServerEnabled(name, false) if server_entry(root, name.as_str()).is_none() => {}
        Setting::McpServerEnabled(name, false) => {
            assign_in(root, &["mcp", "servers", name.as_str()], "enabled", false)?;
        }
        Setting::McpServerEnabled(name, true) => enable_server(root, name.as_str()),
    }
    Ok(parsed.to_string())
}
