use std::borrow::Cow;
use std::cmp::Ordering;

use miso_core::definitions::{AgentCatalog, AgentDefinition};
use miso_core::file_path::is_agent_reference;
pub(crate) use miso_core::file_search::FileReference;
use miso_core::frecency::Scores;

use crate::ranking::{Row, marker, rank};
use crate::slash::PickerItem;

/// The most files listed.
const MAX_RANKED_MATCHES: usize = 50;

/// Every file that matches `query`, best first.
pub(crate) fn matching_file_references<'a>(
    files: &'a [FileReference],
    query: &str,
    scores: &Scores,
) -> impl Iterator<Item = &'a FileReference> {
    let query = query.trim();
    let hide_hidden_paths = !query.starts_with('.');
    let lowercase_query = query.to_lowercase();
    let rows = files.iter().map(|file| {
        let frecency = scores.of(&file.path);
        Row {
            name: &file.path,
            frecency,
            // A hidden file that has been picked is not held back.
            last: hide_hidden_paths && file.hidden() && frecency == 0.0,
        }
    });
    rank(
        query,
        rows,
        |index| basename_boost(&files[index].path, &lowercase_query),
        |left, right| compare_file_reference_metadata(&files[left], &files[right]),
    )
    .into_iter()
    .map(|index| &files[index])
}

fn compare_file_reference_metadata(left: &FileReference, right: &FileReference) -> Ordering {
    right
        .git_changed
        .cmp(&left.git_changed)
        .then_with(|| right.modified.cmp(&left.modified))
        .then_with(|| left.depth().cmp(&right.depth()))
        .then_with(|| left.path.cmp(&right.path))
}

/// How much a match in the file name itself adds. `query` is lowercase.
fn basename_boost(path: &str, query: &str) -> u32 {
    let basename = path.rsplit('/').next().unwrap_or(path);
    // This runs for every match, and only non-ASCII names need an allocation to be lowercased.
    let basename = if basename.is_ascii() {
        Cow::Borrowed(basename)
    } else {
        Cow::Owned(basename.to_lowercase())
    };
    let stem = basename
        .rsplit_once('.')
        .map_or(&*basename, |(stem, _)| stem);

    if basename.eq_ignore_ascii_case(query) || stem.eq_ignore_ascii_case(query) {
        10_000
    } else if basename
        .as_bytes()
        .windows(query.len())
        .any(|window| window.eq_ignore_ascii_case(query.as_bytes()))
    {
        5_000
    } else {
        0
    }
}

/// The Agents `query` names. `./query` names a file only.
pub(crate) fn matching_agents<'a>(
    catalog: Option<&'a AgentCatalog>,
    query: &str,
) -> impl Iterator<Item = &'a AgentDefinition> {
    let wanted = query.to_lowercase();
    let files_only = query.starts_with("./");
    catalog
        .into_iter()
        .flat_map(|catalog| catalog.definitions())
        .filter(move |agent| !files_only && agent.name.to_lowercase().contains(&wanted))
}

/// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
pub(crate) fn file_items(
    references: &[FileReference],
    catalog: Option<&AgentCatalog>,
    query: &str,
    scores: &Scores,
) -> Vec<PickerItem> {
    let mut ranked = matching_agents(catalog, query)
        .map(|agent| {
            let mut item = PickerItem::new(&agent.name, &agent.name, "agent");
            item.agent_badge = Some((agent.name.clone(), agent.color));
            item
        })
        .collect::<Vec<_>>();
    let path_query = query.strip_prefix("./").unwrap_or(query);
    let mut marks = marker(path_query);
    ranked.extend(
        matching_file_references(references, path_query, scores)
            .take(MAX_RANKED_MATCHES)
            .map(|file| {
                let value = if is_agent_reference(&file.path, catalog) {
                    format!("./{}", file.path)
                } else {
                    file.path.clone()
                };
                let mut item = PickerItem::new(value, &file.path, "file");
                item.marks = marks(&item.label);
                item
            }),
    );
    ranked
}

/// How a path is written after the `@`: quoted when a terminator would end the token early.
pub(crate) fn reference_token(path: &str) -> String {
    let needs_quotes = path.chars().any(|character| {
        character.is_whitespace()
            || matches!(character, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
    }) && !path.contains('"');
    if needs_quotes {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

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

    /// The paths that match `query`, best first.
    fn ranked<'a>(files: &'a [FileReference], query: &str) -> Vec<&'a str> {
        matching_file_references(files, query, &Scores::default())
            .map(|file| file.path.as_str())
            .collect()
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

        assert_eq!(
            ranked(&files, ""),
            ["src/new.rs", "src/deep/old.rs", "README.md", ".env"]
        );
    }

    #[test]
    fn dot_prefixed_query_does_not_demote_hidden_paths() {
        let files = vec![file("b.env"), file(".env")];

        assert_eq!(ranked(&files, ".en"), [".env", "b.env"]);
    }

    #[test]
    fn hidden_paths_come_last_within_their_group_only() {
        let files = vec![
            file("t-e-s-t.rs"),
            file(".hidden/test.rs"),
            file("atest.rs"),
            file("src/test.rs"),
        ];

        assert_eq!(
            ranked(&files, "test"),
            ["src/test.rs", ".hidden/test.rs", "atest.rs", "t-e-s-t.rs"]
        );
    }

    #[test]
    fn the_best_50_files_are_listed() {
        let files = (0..60)
            .map(|index| file(&format!("file-{index:02}.rs")))
            .collect::<Vec<_>>();

        for query in ["", "file"] {
            let items = file_items(&files, None, query, &Scores::default());

            assert_eq!(items.len(), 50, "{query:?}");
            assert_eq!(items[0].label, "file-00.rs", "{query:?}");
            assert_eq!(items[49].label, "file-49.rs", "{query:?}");
        }
    }

    #[test]
    fn basename_hits_outrank_weaker_directory_hits() {
        let files = vec![
            file("query/deep/unrelated.rs"),
            file("src/query.rs"),
            file("docs/another-query-note.md"),
        ];

        assert_eq!(ranked(&files, "query")[0], "src/query.rs");
    }

    #[test]
    fn unicode_basename_hits_outrank_weaker_directory_hits() {
        let files = vec![file("src/Über.rs"), file("über/deep/unrelated.rs")];

        assert_eq!(ranked(&files, "über")[0], "src/Über.rs");
    }

    #[test]
    fn file_name_hits_ignore_case() {
        let expected = [
            "src/docs/README.md",
            "readme-old.md",
            "src/docs/MY_README.md",
            "readme/notes.rs",
        ];
        let mut files = expected.map(file);
        files.reverse();

        assert_eq!(ranked(&files, "readme"), expected);
    }

    #[test]
    fn path_queries_can_disambiguate_duplicate_basenames() {
        let files = vec![file("src/main.rs"), file("tests/main.rs")];

        assert_eq!(ranked(&files, "tests main")[0], "tests/main.rs");
    }

    #[test]
    fn fuzzy_query_matches_non_contiguous_path_characters() {
        let files = vec![file("src/file_reference.rs"), file("README.md")];

        assert_eq!(ranked(&files, "frf"), ["src/file_reference.rs"]);
    }
}
