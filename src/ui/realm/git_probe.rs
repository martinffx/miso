//! Effectful edge for the Status Bar: read the branch and diff stat with `git`, always under
//! a deadline (see `git_command`), schedule those probes, and run them off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::ui::realm::footer::{GitSnapshot, parse_shortstat};
use crate::ui::realm::git_command::run_git_with_timeout;
use crate::ui::realm::types::{BackgroundSender, UiMsg};

/// Reads a Git Snapshot for a directory under a timeout. Injected so tests never run git.
pub(super) type GitProbeFn = Arc<dyn Fn(&Path, Duration) -> Option<GitSnapshot> + Send + Sync>;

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
    #[must_use = "true means start a probe now"]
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
    #[must_use = "true means start the queued rerun now"]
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

/// Run `probe` on a background thread and post its outcome as `UiMsg::GitProbeFinished`.
///
/// A panicking probe is reported as a failed one: without a report the caller's
/// `ProbeSchedule` would stay `Running` and probing would stop for good.
pub(super) fn spawn(probe: GitProbeFn, root: PathBuf, timeout: Duration, tx: BackgroundSender) {
    std::thread::spawn(move || {
        let snapshot =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe(&root, timeout)))
                .unwrap_or(None);
        tx.send(UiMsg::GitProbeFinished(snapshot));
    });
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
        let _ = schedule.request();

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

    #[test]
    fn spawn_posts_the_probe_result_as_a_finished_message() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let probe: GitProbeFn = Arc::new(|_, _| Some(GitSnapshot::NoBranch));

        spawn(
            probe,
            PathBuf::from("."),
            TIMEOUT,
            BackgroundSender::new(tx),
        );

        assert_eq!(
            rx.blocking_recv(),
            Some(UiMsg::GitProbeFinished(Some(GitSnapshot::NoBranch)))
        );
    }

    #[test]
    fn spawn_hands_the_probe_its_root_and_timeout() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let seen = Arc::new(std::sync::Mutex::new(None));
        let probe_seen = seen.clone();
        let probe: GitProbeFn = Arc::new(move |root, timeout| {
            *probe_seen.lock().unwrap() = Some((root.to_path_buf(), timeout));
            None
        });

        spawn(
            probe,
            PathBuf::from("/work/tree"),
            Duration::from_millis(250),
            BackgroundSender::new(tx),
        );
        rx.blocking_recv().expect("finished message");

        assert_eq!(
            *seen.lock().unwrap(),
            Some((PathBuf::from("/work/tree"), Duration::from_millis(250)))
        );
    }

    #[test]
    fn a_panicking_probe_still_reports_back_as_failed() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let probe: GitProbeFn = Arc::new(|_, _| panic!("probe bug"));

        spawn(
            probe,
            PathBuf::from("."),
            TIMEOUT,
            BackgroundSender::new(tx),
        );

        // Without a report the schedule would stay Running and probing would stop for good.
        assert_eq!(rx.blocking_recv(), Some(UiMsg::GitProbeFinished(None)));
    }
}
