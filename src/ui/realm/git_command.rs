//! Shared edge for running `git` under a deadline. Never call this from the UI thread.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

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

    // Drain stdout while waiting: git blocks once the pipe buffer fills, so reading
    // only after exit would turn large output into a timeout.
    let mut stdout = child.stdout.take()?;
    let (bytes_tx, bytes_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = bytes_tx.send(bytes);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                // The reader is left to finish on its own: a grandchild may still
                // hold the pipe open, and the caller must not wait for it.
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };

    // git has exited, but a process it started may still hold the pipe open. The
    // deadline bounds the whole call, so wait for the output only until then.
    let stdout = bytes_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?;
    Some(Output {
        status,
        stdout,
        stderr: Vec::new(),
    })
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
}
