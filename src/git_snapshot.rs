//! The Git Snapshot: the branch and diff stat of a directory, read by running `git` under a
//! deadline (see `git_command`). The UI shows it in the Status Bar; the Daemon reads it for a
//! Client from the Session's Workspace Root.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::git_command::run_git_with_timeout;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStat {
    pub insertions: u32,
    pub deletions: u32,
}

/// Branch and diff read by one probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitSnapshot {
    /// Detached HEAD or no repository: both git segments are hidden.
    NoBranch,
    /// On a branch. `diff: None` is an unborn branch, which has no `HEAD` to diff.
    Branch {
        name: String,
        diff: Option<DiffStat>,
    },
}

#[cfg(test)]
impl GitSnapshot {
    /// A `Branch` snapshot from plain numbers, for tests.
    pub(crate) fn branch(name: &str, diff: Option<(u32, u32)>) -> Self {
        Self::Branch {
            name: name.to_string(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }
}

/// Parse the output of `git diff --shortstat`. Empty output is no change.
pub fn parse_shortstat(output: &str) -> DiffStat {
    let mut stat = DiffStat::default();
    for part in output.split(',') {
        let mut words = part.split_whitespace();
        let (Some(count), Some(label)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(count) = count.parse::<u32>() else {
            continue;
        };
        if label.starts_with("insertion") {
            stat.insertions = count;
        } else if label.starts_with("deletion") {
            stat.deletions = count;
        }
    }
    stat
}

/// Read one Git Snapshot.
///
/// `None` means a call timed out or could not run, so the caller should keep
/// its previous snapshot. Not being in a repository, or being on a detached
/// HEAD, is a successful probe that finds `NoBranch`.
pub fn probe(root: &Path, timeout: Duration) -> Option<GitSnapshot> {
    // `symbolic-ref` names an unborn branch too; `rev-parse` cannot tell an
    // unborn repository from a missing one. Exit 1 is detached, 128 no repo.
    let head = run_git_with_timeout(root, &["symbolic-ref", "--short", "-q", "HEAD"], timeout)?;
    let branch = head
        .status
        .success()
        .then(|| String::from_utf8_lossy(&head.stdout).trim().to_string())
        .filter(|branch| !branch.is_empty());
    let Some(name) = branch else {
        return Some(GitSnapshot::NoBranch);
    };

    let stat = run_git_with_timeout(root, &["diff", "--shortstat", "HEAD"], timeout)?;
    let diff = stat
        .status
        .success()
        .then(|| parse_shortstat(&String::from_utf8_lossy(&stat.stdout)));
    Some(GitSnapshot::Branch { name, diff })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    fn committed_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-q", "-m", "init"]);
        dir
    }

    #[test]
    fn shortstat_with_insertions_and_deletions() {
        let stat = parse_shortstat(" 3 files changed, 12 insertions(+), 4 deletions(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (12, 4));
    }

    #[test]
    fn shortstat_with_insertions_only() {
        let stat = parse_shortstat(" 1 file changed, 5 insertions(+)\n");
        assert_eq!((stat.insertions, stat.deletions), (5, 0));
    }

    #[test]
    fn shortstat_with_deletions_only() {
        let stat = parse_shortstat(" 2 files changed, 7 deletions(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (0, 7));
    }

    #[test]
    fn shortstat_empty_output_is_default() {
        assert_eq!(parse_shortstat(""), DiffStat::default());
        assert_eq!(parse_shortstat("\n"), DiffStat::default());
    }

    #[test]
    fn shortstat_singular_forms() {
        let stat = parse_shortstat(" 1 file changed, 1 insertion(+), 1 deletion(-)\n");
        assert_eq!((stat.insertions, stat.deletions), (1, 1));
    }

    #[test]
    fn clean_tree_then_an_edit() {
        let dir = committed_repo();

        assert_eq!(
            probe(dir.path(), TIMEOUT),
            Some(GitSnapshot::branch("main", Some((0, 0))))
        );

        std::fs::write(dir.path().join("a.txt"), "one\nthree\nfour\n").unwrap();
        assert_eq!(
            probe(dir.path(), TIMEOUT),
            Some(GitSnapshot::branch("main", Some((2, 1))))
        );
    }

    #[test]
    fn non_repo_has_no_branch() {
        let dir = TempDir::new().unwrap();
        // git walks up, so this only holds when the temp dir is not inside a checkout.
        let inside_work_tree =
            run_git_with_timeout(dir.path(), &["rev-parse", "--is-inside-work-tree"], TIMEOUT)
                .is_some_and(|output| output.status.success());
        if inside_work_tree {
            eprintln!("skipped: TMPDIR is inside a git work tree");
            return;
        }
        assert_eq!(probe(dir.path(), TIMEOUT), Some(GitSnapshot::NoBranch));
    }

    #[test]
    fn unborn_repo_has_the_branch_and_no_diff() {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"]);
        assert_eq!(
            probe(dir.path(), TIMEOUT),
            Some(GitSnapshot::branch("main", None))
        );
    }

    #[test]
    fn detached_head_has_no_branch() {
        let dir = committed_repo();
        git(dir.path(), &["checkout", "-q", "--detach"]);
        assert_eq!(probe(dir.path(), TIMEOUT), Some(GitSnapshot::NoBranch));
    }
}
