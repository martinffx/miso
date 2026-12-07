//! The File Reference scan: walks a Workspace Root for the files a File Reference can name, with
//! what ranking needs of each (modified time, depth, hidden, changed in git). The Daemon runs it
//! against a Session's Workspace Root and sends the result to the Client, which ranks it
//! (`ui::realm::file_reference`); the in-process build runs it on the Picker's worker thread.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ignore::{DirEntry, WalkBuilder};
use serde::{Deserialize, Serialize};

use crate::git_command::run_git_with_timeout;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    pub(crate) path: String,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) depth: usize,
    pub(crate) hidden: bool,
    pub(crate) git_changed: bool,
}

impl FileReference {
    #[cfg(test)]
    pub(crate) fn from_path(path: impl Into<String>) -> Self {
        let path = path.into();
        Self {
            depth: path.split('/').count(),
            hidden: path.split('/').any(|component| component.starts_with('.')),
            path,
            modified: None,
            git_changed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileReferenceSearchOptions {
    pub(crate) max_walk_entries: usize,
    pub(crate) max_discovered: usize,
}

impl Default for FileReferenceSearchOptions {
    fn default() -> Self {
        Self {
            max_walk_entries: 10_000,
            max_discovered: 200,
        }
    }
}

#[cfg(test)]
pub(crate) fn discover_file_references_until(
    root: &Path,
    options: FileReferenceSearchOptions,
    is_cancelled: impl FnMut() -> bool,
) -> Vec<FileReference> {
    discover_file_references_with_git_timeout_until(
        root,
        options,
        Duration::from_millis(crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS),
        is_cancelled,
    )
}

pub(crate) fn discover_file_references_with_git_timeout_until(
    root: &Path,
    options: FileReferenceSearchOptions,
    git_timeout: Duration,
    mut is_cancelled: impl FnMut() -> bool,
) -> Vec<FileReference> {
    if options.max_walk_entries == 0 || options.max_discovered == 0 {
        return Vec::new();
    }

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .parents(false)
        .require_git(false)
        .filter_entry(|entry| !is_vcs_metadata_dir(entry))
        .build();

    let mut files = Vec::new();

    for result in walker.take(options.max_walk_entries) {
        if is_cancelled() {
            return Vec::new();
        }
        let Ok(entry) = result else {
            continue;
        };

        let file_type = entry.file_type();
        if !file_type.is_some_and(|file_type| file_type.is_file()) {
            continue;
        }

        let Some(file) = relative_file_reference(root, &entry) else {
            continue;
        };

        files.push(file);
    }

    if is_cancelled() {
        return Vec::new();
    }
    let git_changed = git_changed_paths(root, git_timeout);
    if is_cancelled() {
        return Vec::new();
    }
    for file in &mut files {
        file.git_changed = git_changed.contains(&file.path);
    }
    files.sort_by(compare_bare_file_references);
    files.truncate(options.max_discovered);

    files
}

pub(crate) fn compare_bare_file_references(
    left: &FileReference,
    right: &FileReference,
) -> std::cmp::Ordering {
    hidden_rank(left, true)
        .cmp(&hidden_rank(right, true))
        .then_with(|| compare_file_reference_metadata(left, right))
}

pub(crate) fn compare_file_reference_metadata(
    left: &FileReference,
    right: &FileReference,
) -> std::cmp::Ordering {
    right
        .git_changed
        .cmp(&left.git_changed)
        .then_with(|| right.modified.cmp(&left.modified))
        .then_with(|| left.depth.cmp(&right.depth))
        .then_with(|| left.path.cmp(&right.path))
}

pub(crate) fn hidden_rank(file: &FileReference, hide_hidden_paths: bool) -> usize {
    usize::from(hide_hidden_paths && file.hidden)
}

fn relative_file_reference(root: &Path, entry: &DirEntry) -> Option<FileReference> {
    let relative = entry.path().strip_prefix(root).ok()?;
    let components = relative
        .components()
        .map(|component| component.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;

    if components
        .iter()
        .any(|component| is_vcs_metadata_component(component))
    {
        return None;
    }

    let path = components.join("/");

    if path.is_empty() || path.contains('"') || path.chars().any(char::is_control) {
        return None;
    }

    Some(FileReference {
        hidden: components
            .iter()
            .any(|component| component.starts_with('.') && *component != "."),
        depth: components.len(),
        modified: entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            // The wire cannot carry a time before the epoch.
            .filter(|time| time.duration_since(std::time::UNIX_EPOCH).is_ok()),
        git_changed: false,
        path,
    })
}

fn git_changed_paths(root: &Path, timeout: Duration) -> HashSet<String> {
    let Some(output) = run_git_with_timeout(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
        timeout,
    ) else {
        return HashSet::new();
    };

    if output.status.success() {
        parse_git_changed_paths(&output.stdout, git_path_prefix(root).as_deref())
    } else {
        HashSet::new()
    }
}

fn git_path_prefix(root: &Path) -> Option<String> {
    let repo_root = root
        .ancestors()
        .find(|ancestor| ancestor.join(".git").exists())?;
    let relative = root.strip_prefix(repo_root).ok()?;
    (!relative.as_os_str().is_empty()).then(|| {
        let mut prefix = relative.to_string_lossy().replace('\\', "/");
        prefix.push('/');
        prefix
    })
}

fn parse_git_changed_paths(output: &[u8], prefix: Option<&str>) -> HashSet<String> {
    let mut records = output.split(|byte| *byte == b'\0');
    let mut paths = HashSet::new();

    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        let status = &record[..2];
        let path = String::from_utf8_lossy(&record[3..]);
        let path = prefix
            .and_then(|prefix| path.strip_prefix(prefix))
            .unwrap_or(&path);
        paths.insert(path.to_string());
        if status.iter().any(|byte| matches!(*byte, b'R' | b'C')) {
            let _ = records.next();
        }
    }

    paths
}

fn is_vcs_metadata_dir(entry: &DirEntry) -> bool {
    entry
        .file_type()
        .is_some_and(|file_type| file_type.is_dir())
        && entry
            .file_name()
            .to_str()
            .is_some_and(is_vcs_metadata_component)
}

fn is_vcs_metadata_component(component: &str) -> bool {
    matches!(component, ".git" | ".jj" | ".hg" | ".svn")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_file(root: &Path, relative: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, "content").unwrap();
    }

    fn discovered_paths(root: &Path) -> Vec<String> {
        discover_file_references_until(root, FileReferenceSearchOptions::default(), || false)
            .into_iter()
            .map(|file| file.path)
            .collect()
    }

    #[test]
    fn a_file_modified_before_1970_has_no_modified_time_the_wire_can_carry() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "old.txt");
        let day = Duration::from_secs(86_400);
        fs::File::options()
            .write(true)
            .open(temp.path().join("old.txt"))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH - day)
            .unwrap();

        let files = discover_file_references_until(
            temp.path(),
            FileReferenceSearchOptions::default(),
            || false,
        );

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].modified, None);
        serde_json::to_string(&files[0]).expect("serialises");
    }

    #[test]
    fn discovers_regular_files_as_relative_paths() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "src/main.rs");
        write_file(temp.path(), "README.md");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["README.md", "src/main.rs"]);
    }

    #[test]
    fn discovers_hidden_files_and_files_under_dot_directories() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), ".env");
        write_file(temp.path(), ".config/secret.toml");
        write_file(temp.path(), "visible.txt");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths[0], "visible.txt");
        assert_eq!(paths.len(), 3);
        assert!(paths.contains(&".config/secret.toml".to_string()));
        assert!(paths.contains(&".env".to_string()));
    }

    #[test]
    fn respects_gitignore_files() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), ".gitignore");
        fs::write(temp.path().join(".gitignore"), "ignored.log\nbuild/\n").unwrap();
        write_file(temp.path(), "ignored.log");
        write_file(temp.path(), "build/output.txt");
        write_file(temp.path(), "src/main.rs");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["src/main.rs", ".gitignore"]);
    }

    #[test]
    fn ignores_parent_gitignore_rules_that_exclude_the_scan_root() {
        let temp = TempDir::new().unwrap();
        fs::write(temp.path().join(".gitignore"), ".worktrees/\n").unwrap();
        let root = temp.path().join(".worktrees/file-references");
        write_file(&root, ".gitignore");
        fs::write(root.join(".gitignore"), "target\n").unwrap();
        write_file(&root, "Cargo.toml");
        write_file(&root, "src/main.rs");
        write_file(&root, "target/debug/miso");

        let paths = discovered_paths(&root);

        assert_eq!(paths.len(), 3);
        assert!(paths.contains(&".gitignore".to_string()));
        assert!(paths.contains(&"Cargo.toml".to_string()));
        assert!(paths.contains(&"src/main.rs".to_string()));
    }

    #[test]
    fn excludes_vcs_metadata_directories_while_including_other_hidden_files() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), ".env");
        write_file(temp.path(), ".git/config");
        write_file(temp.path(), ".jj/repo/store/git_target");
        write_file(temp.path(), "src/main.rs");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["src/main.rs", ".env"]);
    }

    #[test]
    fn excludes_directories() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("src")).unwrap();
        write_file(temp.path(), "src/main.rs");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["src/main.rs"]);
    }

    #[test]
    fn excludes_paths_that_cannot_be_represented_by_the_agent_grammar() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "normal.rs");
        write_file(temp.path(), "path with spaces.rs");
        write_file(temp.path(), "quote\".rs");
        write_file(temp.path(), "control\u{7}.rs");
        write_file(temp.path(), "report,final.rs");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths.len(), 3);
        assert!(paths.contains(&"normal.rs".to_string()));
        assert!(paths.contains(&"path with spaces.rs".to_string()));
        assert!(paths.contains(&"report,final.rs".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlink_traversal() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().unwrap();
        let external = TempDir::new().unwrap();
        write_file(external.path(), "outside.txt");
        symlink(external.path(), temp.path().join("linked")).unwrap();
        write_file(temp.path(), "inside.txt");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["inside.txt"]);
    }

    #[test]
    fn caps_discovered_files() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "a.txt");
        write_file(temp.path(), "b.txt");
        write_file(temp.path(), "c.txt");

        let paths = discover_file_references_until(
            temp.path(),
            FileReferenceSearchOptions {
                max_walk_entries: 10_000,
                max_discovered: 2,
            },
            || false,
        )
        .into_iter()
        .map(|file| file.path)
        .collect::<Vec<_>>();

        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn caps_walk_work() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "a.txt");

        let paths = discover_file_references_until(
            temp.path(),
            FileReferenceSearchOptions {
                max_walk_entries: 1,
                max_discovered: 200,
            },
            || false,
        )
        .into_iter()
        .map(|file| file.path)
        .collect::<Vec<_>>();

        assert!(paths.is_empty());
    }

    #[test]
    fn stops_walking_when_search_is_cancelled() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "a.txt");
        write_file(temp.path(), "b.txt");
        write_file(temp.path(), "c.txt");
        let mut cancellation_checks = 0;

        let paths = discover_file_references_until(
            temp.path(),
            FileReferenceSearchOptions::default(),
            || {
                cancellation_checks += 1;
                cancellation_checks > 2
            },
        );

        assert!(paths.is_empty());
    }

    #[test]
    fn parses_changed_and_untracked_git_status_paths() {
        let paths =
            parse_git_changed_paths(b" M src/main.rs\0?? new file.rs\0R  new.rs\0old.rs\0", None);

        assert_eq!(
            paths,
            HashSet::from([
                "src/main.rs".to_string(),
                "new file.rs".to_string(),
                "new.rs".to_string(),
            ])
        );
    }

    #[test]
    fn parses_git_status_relative_to_the_scan_root() {
        let paths = parse_git_changed_paths(b" M nested/src/main.rs\0", Some("nested/"));

        assert_eq!(paths, HashSet::from(["src/main.rs".to_string()]));
    }
}
