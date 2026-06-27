use std::path::Path;

use ignore::WalkBuilder;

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
        .filter(|entry| entry.file_type().is_some_and(|file_type| file_type.is_file()))
        .filter_map(|entry| relative_file_reference(root, entry.path()))
        .collect::<Vec<_>>();

    files.sort_by(|left, right| left.path.cmp(&right.path));
    files.truncate(options.max_discovered);
    files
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
}
