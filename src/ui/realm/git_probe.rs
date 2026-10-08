//! Effectful edge for the Status Bar: read the branch and diff stat with `git`,
//! always under a deadline. Never call this from the UI thread.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::ui::realm::footer::{GitSnapshot, parse_shortstat};

/// Run `git <args>` in `root`, killing it if it outlives `timeout`.
///
/// Returns the output whatever the exit status; `None` means git could not be
/// spawned or timed out.
pub(super) fn run_git_with_timeout(
    root: &Path,
    args: &[&str],
    timeout: Duration,
) -> Option<Output> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        // git's output is parsed, so pin its language; and never take the index lock
        // from a background poll, which could fail a git command the user runs.
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }

    child.wait_with_output().ok()
}

/// Read one Git Snapshot.
///
/// `None` means a call timed out or could not run, so the caller should keep
/// its previous snapshot. Not being in a repository, or being on a detached
/// HEAD, is a successful probe with `branch: None`.
pub(super) fn probe(root: &Path, timeout: Duration) -> Option<GitSnapshot> {
    // `symbolic-ref` names an unborn branch too; `rev-parse` cannot tell an
    // unborn repository from a missing one. Exit 1 is detached, 128 no repo.
    let head = run_git_with_timeout(root, &["symbolic-ref", "--short", "-q", "HEAD"], timeout)?;
    let branch = head
        .status
        .success()
        .then(|| String::from_utf8_lossy(&head.stdout).trim().to_string())
        .filter(|branch| !branch.is_empty());
    let Some(branch) = branch else {
        return Some(GitSnapshot {
            branch: None,
            diff: None,
        });
    };

    let stat = run_git_with_timeout(root, &["diff", "--shortstat", "HEAD"], timeout)?;
    let diff = stat
        .status
        .success()
        .then(|| parse_shortstat(&String::from_utf8_lossy(&stat.stdout)));
    Some(GitSnapshot {
        branch: Some(branch),
        diff,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::footer::DiffStat;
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
    fn clean_tree_then_an_edit() {
        let dir = committed_repo();

        let snapshot = probe(dir.path(), TIMEOUT).expect("probe");
        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert_eq!(snapshot.diff, Some(DiffStat::default()));

        std::fs::write(dir.path().join("a.txt"), "one\nthree\nfour\n").unwrap();
        let snapshot = probe(dir.path(), TIMEOUT).expect("probe");
        assert_eq!(
            snapshot.diff,
            Some(DiffStat {
                insertions: 2,
                deletions: 1
            })
        );
    }

    #[test]
    fn non_repo_has_no_branch() {
        let dir = TempDir::new().unwrap();
        let snapshot = probe(dir.path(), TIMEOUT).expect("probe");
        assert_eq!(snapshot.branch, None);
    }

    #[test]
    fn unborn_repo_has_the_branch_and_no_diff() {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"]);
        let snapshot = probe(dir.path(), TIMEOUT).expect("probe");
        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        assert_eq!(snapshot.diff, None);
    }

    #[test]
    fn detached_head_has_no_branch() {
        let dir = committed_repo();
        git(dir.path(), &["checkout", "-q", "--detach"]);
        let snapshot = probe(dir.path(), TIMEOUT).expect("probe");
        assert_eq!(snapshot.branch, None);
    }

    #[test]
    fn git_runs_with_a_pinned_locale_and_optional_locks_off() {
        let dir = TempDir::new().unwrap();
        let output = run_git_with_timeout(
            dir.path(),
            &[
                "-c",
                "alias.env=!echo $LC_ALL $LANGUAGE $GIT_OPTIONAL_LOCKS",
                "env",
            ],
            TIMEOUT,
        )
        .expect("git runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "C C 0");
    }

    #[test]
    fn a_slow_git_call_times_out() {
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        let output = run_git_with_timeout(
            dir.path(),
            &["-c", "alias.slow=!sleep 5", "slow"],
            Duration::from_millis(100),
        );
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_secs(4));
    }
}
