use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

pub(crate) use crate::file_search::FileReference;
use crate::file_search::{
    FileReferenceSearchOptions, compare_bare_file_references, compare_file_reference_metadata,
    discover_file_references_with_git_timeout_until, hidden_rank,
};

const MAX_RANKED_MATCHES: usize = 50;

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
    use std::time::SystemTime;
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
        fs::write(temp.path().join("a.rs"), "content").unwrap();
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
