use miso_core::tool::FileDiff;
use similar::TextDiff;
use std::time::Duration;

/// The most diff text one call stores.
const MAX_DIFF_BYTES: usize = 64 * 1024;
/// Past this the diff is coarser, not missing.
const DIFF_TIMEOUT: Duration = Duration::from_millis(200);

pub(super) fn file_diff(old: &str, new: &str) -> FileDiff {
    let mut diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .to_string();
    if diff.len() > MAX_DIFF_BYTES {
        let end = diff.as_bytes()[..MAX_DIFF_BYTES]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |newline| newline + 1);
        diff.truncate(end);
        diff.push_str("... diff cut at 64 KB");
    }
    diff.truncate(diff.trim_end_matches('\n').len());
    FileDiff { diff }
}

#[cfg(test)]
mod tests {
    use super::{MAX_DIFF_BYTES, file_diff};

    #[test]
    fn a_long_diff_is_cut_after_a_whole_line_and_says_so() {
        let new = "a line of é text\n".repeat(10_000);
        let diff = file_diff("", &new).diff;
        assert!(diff.len() <= MAX_DIFF_BYTES + 32);
        let mut lines = diff.lines().rev();
        assert_eq!(lines.next(), Some("... diff cut at 64 KB"));
        assert_eq!(lines.next(), Some("+a line of é text"));
    }

    #[test]
    fn unchanged_text_has_an_empty_diff() {
        assert_eq!(file_diff("same\n", "same\n").diff, "");
    }
}
