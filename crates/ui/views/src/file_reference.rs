use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher};

pub(crate) use miso_core::file_search::FileReference;
use miso_core::file_search::{
    compare_bare_file_references, compare_file_reference_metadata, hidden_rank,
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
