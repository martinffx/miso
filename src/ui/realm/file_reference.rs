use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use ignore::{DirEntry, WalkBuilder};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

const MAX_RANKED_MATCHES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReference {
    pub(crate) path: String,
    modified: Option<SystemTime>,
    depth: usize,
    hidden: bool,
    git_changed: bool,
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
    tracing::debug!(
        target: "miso::file_reference",
        max_walk_entries = options.max_walk_entries,
        max_discovered = options.max_discovered,
        "[DEBUG-file-ref] scan start"
    );

    if options.max_walk_entries == 0 || options.max_discovered == 0 {
        tracing::debug!(
            target: "miso::file_reference",
            "[DEBUG-file-ref] scan skipped because a limit is zero"
        );
        return Vec::new();
    }

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .parents(false)
        .require_git(false)
        .filter_entry(|entry| !is_vcs_metadata_dir(entry))
        .build();

    let mut walked_entries = 0usize;
    let mut walk_errors = 0usize;
    let mut non_files = 0usize;
    let mut rejected_relative_paths = 0usize;
    let mut files = Vec::new();

    for result in walker.take(options.max_walk_entries) {
        if is_cancelled() {
            return Vec::new();
        }
        walked_entries += 1;
        let entry = match result {
            Ok(entry) => entry,
            Err(error) => {
                walk_errors += 1;
                tracing::trace!(
                    target: "miso::file_reference",
                    error_kind = ?error.io_error().map(std::io::Error::kind),
                    "[DEBUG-file-ref] walk error"
                );
                continue;
            }
        };

        let file_type = entry.file_type();
        if !file_type.is_some_and(|file_type| file_type.is_file()) {
            non_files += 1;
            continue;
        }

        let Some(file) = relative_file_reference(root, &entry) else {
            rejected_relative_paths += 1;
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
    let discovered_before_truncate = files.len();
    files.truncate(options.max_discovered);

    tracing::debug!(
        target: "miso::file_reference",
        walked_entries,
        walk_errors,
        non_files,
        rejected_relative_paths,
        discovered_before_truncate,
        returned = files.len(),
        "[DEBUG-file-ref] scan complete"
    );

    files
}

pub(crate) fn rank_file_references(files: &[FileReference], query: &str) -> Vec<FileReference> {
    let query = query.trim();
    tracing::trace!(
        target: "miso::file_reference",
        input_count = files.len(),
        "[DEBUG-file-ref] rank start"
    );
    if query.is_empty() {
        let mut ranked = files.to_vec();
        ranked.sort_by(compare_bare_file_references);
        ranked.truncate(MAX_RANKED_MATCHES);
        tracing::trace!(
            target: "miso::file_reference",
            output_count = ranked.len(),
            "[DEBUG-file-ref] rank complete for empty query"
        );
        return ranked;
    }

    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let paths = files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();

    let hide_hidden_paths = !query.starts_with('.');
    let mut ranked = pattern
        .match_list(paths, &mut matcher)
        .into_iter()
        .filter_map(|(path, score)| {
            let file = files.iter().find(|file| file.path == path)?.clone();
            Some((file, score + basename_boost(path, query)))
        })
        .collect::<Vec<_>>();

    ranked.sort_by(|(left_file, left_score), (right_file, right_score)| {
        hidden_rank(left_file, hide_hidden_paths)
            .cmp(&hidden_rank(right_file, hide_hidden_paths))
            .then_with(|| right_score.cmp(left_score))
            .then_with(|| compare_file_reference_metadata(left_file, right_file))
    });
    let ranked = ranked
        .into_iter()
        .take(MAX_RANKED_MATCHES)
        .map(|(file, _)| file)
        .collect::<Vec<_>>();

    tracing::trace!(
        target: "miso::file_reference",
        output_count = ranked.len(),
        "[DEBUG-file-ref] rank complete"
    );

    ranked
}

fn basename_boost(path: &str, query: &str) -> u32 {
    let basename = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let stem = basename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(&basename);
    let query = query.to_lowercase();

    if basename == query || stem == query {
        10_000
    } else if basename.contains(&query) {
        5_000
    } else {
        0
    }
}

fn compare_bare_file_references(left: &FileReference, right: &FileReference) -> std::cmp::Ordering {
    hidden_rank(left, true)
        .cmp(&hidden_rank(right, true))
        .then_with(|| compare_file_reference_metadata(left, right))
}

fn compare_file_reference_metadata(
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

fn hidden_rank(file: &FileReference, hide_hidden_paths: bool) -> usize {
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
            .and_then(|metadata| metadata.modified().ok()),
        git_changed: false,
        path,
    })
}

fn git_changed_paths(root: &Path, timeout: Duration) -> HashSet<String> {
    let Ok(mut child) = Command::new("git")
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashSet::new();
    };

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return HashSet::new();
            }
        }
    }

    let Ok(output) = child.wait_with_output() else {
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
    use std::path::Path;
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

    fn file(path: &str) -> FileReference {
        FileReference::from_path(path)
    }

    fn file_with_metadata(
        path: &str,
        modified: Option<SystemTime>,
        git_changed: bool,
    ) -> FileReference {
        let mut file = file(path);
        file.modified = modified;
        file.git_changed = git_changed;
        file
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

    #[test]
    fn bare_ranking_prefers_visible_changed_recent_shallow_files() {
        let epoch = SystemTime::UNIX_EPOCH;
        let files = vec![
            file_with_metadata(
                ".env",
                Some(epoch + std::time::Duration::from_secs(99)),
                true,
            ),
            file_with_metadata("src/deep/old.rs", Some(epoch), true),
            file_with_metadata(
                "README.md",
                Some(epoch + std::time::Duration::from_secs(1)),
                false,
            ),
            file_with_metadata(
                "src/new.rs",
                Some(epoch + std::time::Duration::from_secs(2)),
                true,
            ),
        ];

        let ranked = rank_file_references(&files, "");

        assert_eq!(
            ranked.into_iter().map(|file| file.path).collect::<Vec<_>>(),
            ["src/new.rs", "src/deep/old.rs", "README.md", ".env"]
        );
    }

    #[test]
    fn dot_prefixed_query_does_not_demote_hidden_paths() {
        let files = vec![file(".env"), file("src/env.rs")];

        let ranked = rank_file_references(&files, ".env");

        assert_eq!(hidden_rank(&files[0], false), 0);
        assert_eq!(ranked[0].path, ".env");
    }

    #[test]
    fn empty_query_returns_capped_ranked_results() {
        let files = (0..60)
            .map(|index| file(&format!("file-{index:02}.rs")))
            .collect::<Vec<_>>();

        let ranked = rank_file_references(&files, "");

        assert_eq!(ranked.len(), 50);
        assert_eq!(ranked[0].path, "file-00.rs");
        assert_eq!(ranked[49].path, "file-49.rs");
    }

    #[test]
    fn fuzzy_query_returns_capped_ranked_results() {
        let files = (0..60)
            .map(|index| file(&format!("file-{index:02}.rs")))
            .collect::<Vec<_>>();

        let ranked = rank_file_references(&files, "file");

        assert_eq!(ranked.len(), 50);
    }

    #[test]
    fn basename_hits_outrank_weaker_directory_hits() {
        let files = vec![
            file("query/deep/unrelated.rs"),
            file("src/query.rs"),
            file("docs/another-query-note.md"),
        ];

        let ranked = rank_file_references(&files, "query");

        assert_eq!(ranked[0].path, "src/query.rs");
    }

    #[test]
    fn unicode_basename_hits_outrank_weaker_directory_hits() {
        let files = vec![file("src/Über.rs"), file("über/deep/unrelated.rs")];

        let ranked = rank_file_references(&files, "über");

        assert_eq!(ranked[0].path, "src/Über.rs");
    }

    #[test]
    fn path_queries_can_disambiguate_duplicate_basenames() {
        let files = vec![file("src/main.rs"), file("tests/main.rs")];

        let ranked = rank_file_references(&files, "tests main");

        assert_eq!(ranked[0].path, "tests/main.rs");
    }

    #[test]
    fn fuzzy_query_matches_non_contiguous_path_characters() {
        let files = vec![file("src/file_reference.rs"), file("README.md")];

        let ranked = rank_file_references(&files, "frf");

        assert_eq!(ranked, [file("src/file_reference.rs")]);
    }
}
