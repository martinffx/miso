use std::path::Path;

use ignore::WalkBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

const MAX_RANKED_MATCHES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileReference {
    pub(crate) path: String,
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

pub(crate) fn discover_file_references(
    root: &Path,
    options: FileReferenceSearchOptions,
) -> Vec<FileReference> {
    if options.max_walk_entries == 0 || options.max_discovered == 0 {
        return Vec::new();
    }

    let mut files = WalkBuilder::new(root)
        .hidden(true)
        .follow_links(false)
        .require_git(false)
        .build()
        .take(options.max_walk_entries)
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
        })
        .filter_map(|entry| relative_file_reference(root, entry.path()))
        .collect::<Vec<_>>();

    files.sort_by(|left, right| left.path.cmp(&right.path));
    files.truncate(options.max_discovered);
    files
}

pub(crate) fn rank_file_references(files: &[FileReference], query: &str) -> Vec<FileReference> {
    let query = query.trim();
    if query.is_empty() {
        return files.iter().take(MAX_RANKED_MATCHES).cloned().collect();
    }

    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let paths = files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();

    let mut ranked = pattern
        .match_list(paths, &mut matcher)
        .into_iter()
        .filter_map(|(path, score)| {
            let file = files.iter().find(|file| file.path == path)?.clone();
            Some((file, score + basename_boost(path, query)))
        })
        .collect::<Vec<_>>();

    ranked.sort_by(|(left_file, left_score), (right_file, right_score)| {
        right_score
            .cmp(left_score)
            .then_with(|| left_file.path.cmp(&right_file.path))
    });
    ranked
        .into_iter()
        .take(MAX_RANKED_MATCHES)
        .map(|(file, _)| file)
        .collect()
}

fn basename_boost(path: &str, query: &str) -> u32 {
    let basename = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let stem = basename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(&basename);
    let query = query.to_ascii_lowercase();

    if basename == query || stem == query {
        10_000
    } else if basename.contains(&query) {
        5_000
    } else {
        0
    }
}

fn relative_file_reference(root: &Path, path: &Path) -> Option<FileReference> {
    let relative = path.strip_prefix(root).ok()?;
    let path = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    if path.is_empty() {
        return None;
    }

    Some(FileReference { path })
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
        discover_file_references(root, FileReferenceSearchOptions::default())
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
    fn excludes_hidden_files_and_files_under_dot_directories() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), ".env");
        write_file(temp.path(), ".config/secret.toml");
        write_file(temp.path(), "visible.txt");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["visible.txt"]);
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

        assert_eq!(paths, ["src/main.rs"]);
    }

    #[test]
    fn excludes_directories() {
        let temp = TempDir::new().unwrap();
        fs::create_dir_all(temp.path().join("src")).unwrap();
        write_file(temp.path(), "src/main.rs");

        let paths = discovered_paths(temp.path());

        assert_eq!(paths, ["src/main.rs"]);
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

        let paths = discover_file_references(
            temp.path(),
            FileReferenceSearchOptions {
                max_walk_entries: 10_000,
                max_discovered: 2,
            },
        )
        .into_iter()
        .map(|file| file.path)
        .collect::<Vec<_>>();

        assert_eq!(paths, ["a.txt", "b.txt"]);
    }

    #[test]
    fn caps_walk_work() {
        let temp = TempDir::new().unwrap();
        write_file(temp.path(), "a.txt");

        let paths = discover_file_references(
            temp.path(),
            FileReferenceSearchOptions {
                max_walk_entries: 1,
                max_discovered: 200,
            },
        )
        .into_iter()
        .map(|file| file.path)
        .collect::<Vec<_>>();

        assert!(paths.is_empty());
    }

    fn file(path: &str) -> FileReference {
        FileReference {
            path: path.to_string(),
        }
    }

    #[test]
    fn empty_query_returns_capped_ranked_results() {
        let files = (0..60)
            .map(|index| file(&format!("file-{index:02}.rs")))
            .collect::<Vec<_>>();

        let ranked = rank_file_references(&files, "");

        assert_eq!(ranked.len(), MAX_RANKED_MATCHES);
        assert_eq!(ranked[0].path, "file-00.rs");
        assert_eq!(ranked[49].path, "file-49.rs");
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
