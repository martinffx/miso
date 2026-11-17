use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime};

use ignore::{DirEntry, WalkBuilder};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

use crate::ui::realm::git_command::run_git_with_timeout;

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

pub(crate) fn rank_file_references(files: &[FileReference], query: &str) -> Vec<FileReference> {
    let query = query.trim();
    if query.is_empty() {
        let mut ranked = files.to_vec();
        ranked.sort_by(compare_bare_file_references);
        ranked.truncate(MAX_RANKED_MATCHES);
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
    ranked
        .into_iter()
        .take(MAX_RANKED_MATCHES)
        .map(|(file, _)| file)
        .collect::<Vec<_>>()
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

#[derive(Default)]
struct SearchQueue {
    pending: Option<(u64, PathBuf)>,
    running: bool,
}

impl SearchQueue {
    fn enqueue(&mut self, generation: u64, root: PathBuf) -> bool {
        self.pending = Some((generation, root));
        if self.running {
            false
        } else {
            self.running = true;
            true
        }
    }

    fn take_or_stop(&mut self) -> Option<(u64, PathBuf)> {
        let pending = self.pending.take();
        if pending.is_none() {
            self.running = false;
        }
        pending
    }

    fn stop(&mut self) {
        self.running = false;
    }
}

struct SearchWorker {
    queue: Arc<Mutex<SearchQueue>>,
}

impl Drop for SearchWorker {
    fn drop(&mut self) {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .stop();
    }
}

/// The background File Reference search: one worker thread scans the workspace for the latest
/// requested search, and a result from any earlier search is dropped as stale.
pub(crate) struct FileSearch {
    generation: u64,
    active_generation: Arc<AtomicU64>,
    queue: Arc<Mutex<SearchQueue>>,
    spawn: bool,
}

impl FileSearch {
    /// With `spawn` false (tests) a search is numbered but never scanned.
    pub(crate) fn new(spawn: bool) -> Self {
        Self {
            generation: 0,
            active_generation: Arc::new(AtomicU64::new(0)),
            queue: Arc::default(),
            spawn,
        }
    }

    /// Supersedes any earlier search and scans `root`; `deliver` gets the generation and files
    /// of a scan that was not superseded while it ran.
    pub(crate) fn start(
        &mut self,
        root: PathBuf,
        git_timeout: Duration,
        deliver: impl Fn(u64, Vec<FileReference>) + Send + 'static,
    ) {
        self.generation = self.generation.wrapping_add(1);
        self.active_generation
            .store(self.generation, Ordering::Release);
        if !self.spawn {
            return;
        }
        let should_spawn = self
            .queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .enqueue(self.generation, root);
        if !should_spawn {
            return;
        }

        let active_generation = self.active_generation.clone();
        let queue = self.queue.clone();
        std::thread::spawn(move || {
            let _worker = SearchWorker {
                queue: queue.clone(),
            };
            loop {
                let Some((generation, root)) = queue
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take_or_stop()
                else {
                    break;
                };
                let files = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    discover_file_references_with_git_timeout_until(
                        &root,
                        FileReferenceSearchOptions::default(),
                        git_timeout,
                        || active_generation.load(Ordering::Acquire) != generation,
                    )
                }));
                let Ok(files) = files else {
                    tracing::error!(
                        target: "miso::file_reference",
                        generation,
                        "file reference scan panicked"
                    );
                    continue;
                };
                if active_generation.load(Ordering::Acquire) == generation {
                    deliver(generation, files);
                }
            }
        });
    }

    /// Cancels the running scan and makes any result already on its way stale.
    pub(crate) fn cancel(&self) {
        self.active_generation.store(0, Ordering::Release);
    }

    /// The files of a delivered scan, or `None` when a later search superseded it.
    pub(crate) fn finished(
        &self,
        generation: u64,
        files: Vec<FileReference>,
    ) -> Option<Vec<FileReference>> {
        (generation == self.generation).then_some(files)
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.active_generation.load(Ordering::Acquire) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    #[test]
    fn file_reference_search_state_starts_a_new_worker_after_idle_shutdown() {
        let mut state = SearchQueue::default();

        assert!(state.enqueue(1, PathBuf::from("first")));
        assert!(state.running);
        assert!(!state.enqueue(2, PathBuf::from("latest")));
        assert_eq!(state.take_or_stop(), Some((2, PathBuf::from("latest"))));
        assert!(state.running);
        assert_eq!(state.take_or_stop(), None);
        assert!(!state.running);

        assert!(state.enqueue(3, PathBuf::from("next")));
        assert_eq!(state.take_or_stop(), Some((3, PathBuf::from("next"))));
    }

    #[test]
    fn file_reference_search_worker_releases_liveness_after_panic() {
        let state = Arc::new(Mutex::new(SearchQueue::default()));
        assert!(state.lock().unwrap().enqueue(1, PathBuf::from("first")));

        let worker_state = state.clone();
        let result = std::panic::catch_unwind(move || {
            let _worker = SearchWorker {
                queue: worker_state,
            };
            panic!("simulated file reference scanner panic");
        });

        assert!(result.is_err());
        let mut state = state.lock().unwrap();
        assert!(!state.running);
        assert!(state.enqueue(2, PathBuf::from("replacement")));
    }

    #[test]
    fn file_search_drops_results_of_a_superseded_search() {
        let mut search = FileSearch::new(false);
        search.start(PathBuf::from("."), Duration::ZERO, |_, _| {});
        let first = search.generation();
        search.start(PathBuf::from("."), Duration::ZERO, |_, _| {});

        assert_eq!(
            search.finished(first, vec![FileReference::from_path("old.rs")]),
            None
        );
        let latest = search.generation();
        assert_eq!(
            search.finished(latest, vec![FileReference::from_path("new.rs")]),
            Some(vec![FileReference::from_path("new.rs")])
        );
    }

    #[test]
    fn file_search_cancel_marks_the_search_cancelled() {
        let mut search = FileSearch::new(false);
        search.start(PathBuf::from("."), Duration::ZERO, |_, _| {});
        assert!(!search.is_cancelled());
        search.cancel();
        assert!(search.is_cancelled());
    }

    #[test]
    fn file_search_delivers_the_scan_of_the_latest_search() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "a.rs");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut search = FileSearch::new(true);
        search.start(
            temp.path().to_path_buf(),
            Duration::from_millis(500),
            move |g, f| {
                let _ = tx.send((g, f));
            },
        );

        let (generation, files) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let files = search.finished(generation, files).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "a.rs");
    }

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
