//! Shared edge for running `git`, and other commands, under a deadline. Never call this from the
//! UI thread.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The most output a command may print: a listing of about a million paths. More is refused, since
/// a list cut short would pass for a whole one.
const MAX_STDOUT_BYTES: u64 = 64 * 1024 * 1024;

/// Run `git <args>` in the Workspace Root `root`, killing it if it outlives `timeout`.
///
/// Only for a known Workspace Root: git uses `<root>/.git` and never searches for a repo, so one
/// planted in a parent folder, or in the root itself as a bare repo, cannot run its
/// `core.fsmonitor` here. A root with no `.git` is not a repo. Naming the repo also skips git's
/// ownership check (`safe.directory`), which opening the root has already made.
///
/// Returns the output whatever the exit status; `None` means git could not be
/// spawned or timed out.
pub(crate) fn run_git_with_timeout(
    root: &Path,
    args: &[&str],
    timeout: Duration,
) -> Option<Output> {
    let mut command = Command::new("git");
    command
        .args(["--git-dir=.git", "--work-tree=."])
        .args(args)
        .current_dir(root)
        // git's output is parsed, so pin its language; and never take the index lock
        // from a background poll, which could fail a git command the user runs.
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_OPTIONAL_LOCKS", "0");
    output_with_timeout(command, timeout)
}

/// Runs `command` with no input, killing it if it outlives `timeout`: its status and stdout, or
/// `None` when it could not be spawned, timed out or printed more than `MAX_STDOUT_BYTES`.
pub fn output_with_timeout(mut command: Command, timeout: Duration) -> Option<Output> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    wait_for_output(child, timeout, MAX_STDOUT_BYTES).ok()
}

/// Why a spawned child gave no output.
pub(crate) enum WaitError {
    TimedOut,
    TooMuchOutput,
    Io(io::Error),
}

/// Waits for `child`, whose stdout is piped, killing and reaping it if it outlives `timeout`: its
/// status and at most `max_bytes` of stdout.
pub(crate) fn wait_for_output(
    mut child: Child,
    timeout: Duration,
    max_bytes: u64,
) -> Result<Output, WaitError> {
    // Drain stdout while waiting: git blocks once the pipe buffer fills, so reading
    // only after exit would turn large output into a timeout.
    let stdout = child.stdout.take();
    let (bytes_tx, bytes_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let Some(stdout) = stdout else { return };
        // One byte over tells too much output from output that just fits. Sending nothing makes the
        // caller see a failure, and dropping the pipe ends a command that is still writing.
        let _ = stdout.take(max_bytes + 1).read_to_end(&mut bytes);
        if bytes.len() as u64 <= max_bytes {
            let _ = bytes_tx.send(bytes);
        }
    });

    let deadline = Instant::now() + timeout;
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // The child has exited, but a process it started may still hold the pipe open.
                // The deadline bounds the whole call, so wait for the output only until then.
                let left = deadline.saturating_duration_since(Instant::now());
                return match bytes_rx.recv_timeout(left) {
                    Ok(stdout) => Ok(Output {
                        status,
                        stdout,
                        stderr: Vec::new(),
                    }),
                    Err(RecvTimeoutError::Timeout) => Err(WaitError::TimedOut),
                    Err(RecvTimeoutError::Disconnected) => Err(WaitError::TooMuchOutput),
                };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => break WaitError::TimedOut,
            Err(error) => break WaitError::Io(error),
        }
    };
    // The reader is left to finish on its own: a grandchild may still hold the pipe open, and
    // the caller must not wait for it.
    let _ = child.kill();
    let _ = child.wait();
    Err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const TIMEOUT: Duration = Duration::from_secs(10);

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
            &["-c", "alias.slow=!exec sleep 5", "slow"],
            Duration::from_millis(100),
        );
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn output_larger_than_the_pipe_buffer_is_returned() {
        let dir = TempDir::new().unwrap();
        let output = run_git_with_timeout(
            dir.path(),
            &["-c", "alias.big=!head -c 200000 /dev/zero", "big"],
            Duration::from_secs(3),
        )
        .expect("git must not block on a full stdout pipe");
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 200_000);
    }

    #[test]
    fn output_over_the_limit_is_refused_rather_than_cut_short() {
        let dir = TempDir::new().unwrap();
        let alias = format!("alias.big=!head -c {} /dev/zero", MAX_STDOUT_BYTES + 1);
        let started = Instant::now();
        let output = run_git_with_timeout(dir.path(), &["-c", &alias, "big"], TIMEOUT);
        assert!(output.is_none());
        assert!(started.elapsed() < TIMEOUT, "refused, not timed out");
    }

    #[test]
    fn a_background_process_holding_stdout_cannot_outlive_the_deadline() {
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        // git exits at once, but the backgrounded sleep keeps the stdout pipe open.
        let output = run_git_with_timeout(
            dir.path(),
            &["-c", "alias.bg=!sleep 5 & echo hi", "bg"],
            Duration::from_millis(300),
        );
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_failing_command_still_returns_its_output() {
        let dir = TempDir::new().unwrap();
        let output =
            run_git_with_timeout(dir.path(), &["not-a-git-command"], TIMEOUT).expect("git runs");
        assert!(!output.status.success());
    }

    /// A marker script git would run as `core.fsmonitor`, and the file it creates.
    fn fsmonitor(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let marker = dir.join("marker");
        let script = dir.join("fsmonitor.sh");
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, marker)
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    /// Run Miso's snapshot and file-search git paths from `root`.
    fn run_miso_git_paths(root: &Path) {
        let _ = crate::git_snapshot::probe(root, TIMEOUT);
        let _ = crate::file_search::discover_file_references(
            root,
            crate::file_search::FileReferenceSearchOptions::default(),
            Some(TIMEOUT),
        );
    }

    fn non_git_root_under(parent: &Path) -> std::path::PathBuf {
        let root = parent.join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "x").unwrap();
        root
    }

    /// Plants a repo in the folder `name`, then runs Miso's git from a non-git root inside it.
    fn assert_a_repo_planted_in_the_parent_is_not_run(name: &str) {
        let dir = TempDir::new().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let (script, marker) = fsmonitor(&parent);
        let work = parent.join(name);
        std::fs::create_dir(&work).unwrap();
        git(&work, &["init", "-q"]);
        std::fs::write(work.join("a.txt"), "x").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "c"]);
        git(
            &work,
            &["config", "core.fsmonitor", script.to_str().unwrap()],
        );
        let root = non_git_root_under(&work);

        // Sanity: plain git from the root does run the marker.
        let _ = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output();
        assert!(marker.exists(), "the plant must work when unguarded");
        std::fs::remove_file(&marker).unwrap();

        run_miso_git_paths(&root);

        assert!(!marker.exists(), "git ran the planted core.fsmonitor");
    }

    #[test]
    fn a_repo_planted_in_the_parent_of_a_non_git_root_is_not_run() {
        assert_a_repo_planted_in_the_parent_is_not_run("work");
    }

    #[test]
    fn a_repo_planted_in_a_parent_whose_path_has_a_colon_is_not_run() {
        assert_a_repo_planted_in_the_parent_is_not_run("wo:rk");
    }

    #[test]
    fn an_implicit_bare_repo_in_a_non_git_root_is_not_run() {
        let dir = TempDir::new().unwrap();
        let parent = dir.path().canonicalize().unwrap();
        let (script, marker) = fsmonitor(&parent);
        let root = non_git_root_under(&parent);
        git(&root, &["init", "-q", "--bare"]);
        std::fs::write(
            root.join("config"),
            format!(
                "[core]\n\trepositoryformatversion = 0\n\tworktree = {}\n\tfsmonitor = {}\n",
                root.display(),
                script.display()
            ),
        )
        .unwrap();

        // Sanity: plain git discovers the implicit bare repo in the root and runs the marker.
        let _ = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output();
        assert!(marker.exists(), "the plant must work when unguarded");
        std::fs::remove_file(&marker).unwrap();

        run_miso_git_paths(&root);

        assert!(!marker.exists(), "git ran the planted core.fsmonitor");
    }

    #[test]
    fn a_repo_root_a_linked_worktree_and_a_submodule_give_branch_and_changes() {
        let dir = TempDir::new().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "c"]);
        let linked = base.join("linked");
        git(&repo, &["worktree", "add", "-q", linked.to_str().unwrap()]);

        let outer = base.join("outer");
        std::fs::create_dir(&outer).unwrap();
        git(&outer, &["init", "-q"]);
        let source = repo.to_str().unwrap();
        git(
            &outer,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source,
                "sub",
            ],
        );
        let submodule = outer.join("sub");

        for (root, branch) in [(&repo, "main"), (&linked, "linked"), (&submodule, "main")] {
            std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
            assert_eq!(
                crate::git_snapshot::probe(root, TIMEOUT),
                Some(crate::git_snapshot::GitSnapshot::branch(
                    branch,
                    Some((1, 0))
                ))
            );
            let files = crate::file_search::discover_file_references(
                root,
                crate::file_search::FileReferenceSearchOptions::default(),
                Some(TIMEOUT),
            );
            assert!(files.iter().any(|f| f.path == "a.txt" && f.git_changed));
        }
    }
}
