//! Effectful edge for the Status Bar: read the branch and diff stat with `git`,
//! always under a deadline (see `git_command`). Never call this from the UI thread.

use std::path::Path;
use std::time::Duration;

use crate::ui::realm::footer::{GitSnapshot, parse_shortstat};
use crate::ui::realm::git_command::run_git_with_timeout;

/// Keeps at most one probe running, with at most one rerun queued behind it.
///
/// Pure bookkeeping: the caller starts the probe thread when a method returns true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ProbeSchedule {
    #[default]
    Idle,
    Running,
    RunningQueued,
}

impl ProbeSchedule {
    /// A probe was requested. True means start one now.
    pub(super) fn request(&mut self) -> bool {
        match self {
            Self::Idle => {
                *self = Self::Running;
                true
            }
            Self::Running | Self::RunningQueued => {
                *self = Self::RunningQueued;
                false
            }
        }
    }

    /// The running probe finished. True means start the one queued rerun now.
    pub(super) fn finished(&mut self) -> bool {
        match self {
            Self::RunningQueued => {
                *self = Self::Running;
                true
            }
            Self::Running | Self::Idle => {
                *self = Self::Idle;
                false
            }
        }
    }
}

/// Read one Git Snapshot.
///
/// `None` means a call timed out or could not run, so the caller should keep
/// its previous snapshot. Not being in a repository, or being on a detached
/// HEAD, is a successful probe that finds `NoBranch`.
pub(super) fn probe(root: &Path, timeout: Duration) -> Option<GitSnapshot> {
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
    use crate::ui::realm::footer::DiffStat;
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

    fn branch(name: &str, diff: Option<(u32, u32)>) -> GitSnapshot {
        GitSnapshot::Branch {
            name: name.to_string(),
            diff: diff.map(|(insertions, deletions)| DiffStat {
                insertions,
                deletions,
            }),
        }
    }

    #[test]
    fn clean_tree_then_an_edit() {
        let dir = committed_repo();

        assert_eq!(
            probe(dir.path(), TIMEOUT),
            Some(branch("main", Some((0, 0))))
        );

        std::fs::write(dir.path().join("a.txt"), "one\nthree\nfour\n").unwrap();
        assert_eq!(
            probe(dir.path(), TIMEOUT),
            Some(branch("main", Some((2, 1))))
        );
    }

    #[test]
    fn non_repo_has_no_branch() {
        let dir = TempDir::new().unwrap();
        assert_eq!(probe(dir.path(), TIMEOUT), Some(GitSnapshot::NoBranch));
    }

    #[test]
    fn unborn_repo_has_the_branch_and_no_diff() {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"]);
        assert_eq!(probe(dir.path(), TIMEOUT), Some(branch("main", None)));
    }

    #[test]
    fn detached_head_has_no_branch() {
        let dir = committed_repo();
        git(dir.path(), &["checkout", "-q", "--detach"]);
        assert_eq!(probe(dir.path(), TIMEOUT), Some(GitSnapshot::NoBranch));
    }

    #[test]
    fn schedule_starts_a_probe_when_idle() {
        let mut schedule = ProbeSchedule::default();
        assert!(schedule.request());
        assert_eq!(schedule, ProbeSchedule::Running);
    }

    #[test]
    fn requests_while_running_collapse_into_one_queued_rerun() {
        let mut schedule = ProbeSchedule::default();
        assert!(schedule.request());

        assert!(!schedule.request());
        assert!(!schedule.request());
        assert_eq!(schedule, ProbeSchedule::RunningQueued);

        assert!(schedule.finished(), "the queued rerun starts now");
        assert_eq!(schedule, ProbeSchedule::Running);
        assert!(!schedule.finished(), "only one rerun was queued");
        assert_eq!(schedule, ProbeSchedule::Idle);
    }

    #[test]
    fn finishing_with_nothing_queued_goes_idle() {
        let mut schedule = ProbeSchedule::default();
        schedule.request();

        assert!(!schedule.finished());
        assert_eq!(schedule, ProbeSchedule::Idle);
        assert!(schedule.request(), "the next request starts immediately");
    }

    #[test]
    fn a_stray_finish_while_idle_stays_idle() {
        let mut schedule = ProbeSchedule::default();
        assert!(!schedule.finished());
        assert_eq!(schedule, ProbeSchedule::Idle);
    }
}
