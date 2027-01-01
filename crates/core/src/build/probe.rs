//! Asks a binary on disk which build of Miso it is, by running it with `--version`. That it runs
//! and says so is all this proves about it.

use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

use semver::Version;

use crate::git_command::{WaitError, wait_for_output};
use crate::spawn_lock::spawn_lock;

/// Far more than a version line.
const MAX_BYTES: u64 = 4 * 1024;
/// How much of an unexpected answer a reason quotes.
const QUOTED_CHARS: usize = 60;

/// What a binary says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probed {
    pub version: Version,
    /// Whether a release published it, rather than anyone else building it.
    pub release: bool,
}

/// Why a binary did not say which build it is.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    #[error("the binary could not be run: {0}")]
    NotRun(io::Error),
    #[error("the binary did not answer --version within {0:?}")]
    TimedOut(Duration),
    #[error("the binary printed too much for --version")]
    TooMuchOutput,
    #[error("the binary failed --version with {0}")]
    Failed(ExitStatus),
    #[error("the binary answered --version with {0:?}, which is not a Miso version")]
    Unexpected(String),
}

/// Runs `exe --version`, killing it if it has not answered within `timeout`. Blocks for at most
/// about that long, so never call it from the UI's frame loop.
pub fn probe(exe: &Path, timeout: Duration) -> Result<Probed, ProbeError> {
    probe_taking(exe, &[], timeout)
}

/// `probe` with `args` before `--version`, which a build that does not know them fails on.
pub fn probe_taking(exe: &Path, args: &[&str], timeout: Duration) -> Result<Probed, ProbeError> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .arg("--version")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = {
        // A binary that hangs is not a short command: without the lock it could hold another
        // child's pipes open, or another child could hold its.
        let _alone = spawn_lock();
        command.spawn().map_err(ProbeError::NotRun)?
    };
    let output = wait_for_output(child, timeout, MAX_BYTES).map_err(|error| match error {
        WaitError::TimedOut => ProbeError::TimedOut(timeout),
        WaitError::TooMuchOutput => ProbeError::TooMuchOutput,
        WaitError::Io(error) => ProbeError::NotRun(error),
    })?;
    if !output.status.success() {
        return Err(ProbeError::Failed(output.status));
    }
    parse(&String::from_utf8_lossy(&output.stdout))
}

/// `miso <version>`, then `(source)` for a source build. Every build reads the version as the
/// second word, so a later one may say more after it.
fn parse(answer: &str) -> Result<Probed, ProbeError> {
    let mut words = answer.split_whitespace();
    let version = match (words.next(), words.next()) {
        (Some("miso"), Some(version)) => Version::parse(version).ok(),
        _ => None,
    };
    let Some(version) = version else {
        let quoted = answer.trim().chars().take(QUOTED_CHARS).collect();
        return Err(ProbeError::Unexpected(quoted));
    };
    Ok(Probed {
        version,
        release: words.next() != Some("(source)"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::Instant;
    use tempfile::TempDir;

    const AMPLE: Duration = Duration::from_secs(10);
    const SHORT: Duration = Duration::from_millis(300);

    /// An executable shell script. A child writes it, so that no test thread ever holds it open
    /// for writing: a process another test forks meanwhile would inherit that and make running it
    /// fail (`ETXTBSY`).
    fn binary(dir: &TempDir, body: &str) -> PathBuf {
        let path = dir.path().join("miso");
        let written = Command::new("sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$1" > "$2" && chmod 755 "$2""#,
            ])
            .args(["sh", body])
            .arg(&path)
            .status()
            .unwrap();
        assert!(written.success());
        path
    }

    fn probe_script(body: &str, timeout: Duration) -> Result<Probed, ProbeError> {
        let dir = TempDir::new().unwrap();
        probe(&binary(&dir, body), timeout)
    }

    fn probed(release: bool) -> Probed {
        Probed {
            version: Version::new(0, 3, 0),
            release,
        }
    }

    #[test]
    fn a_release_says_its_version() {
        let answer = probe_script(r#"[ "$1" = --version ] && echo 'miso 0.3.0'"#, AMPLE);

        assert_eq!(answer.unwrap(), probed(true));
    }

    #[test]
    fn a_source_build_says_that_it_is_one() {
        let answer = probe_script("echo 'miso 0.3.0 (source)'", AMPLE);

        assert_eq!(answer.unwrap(), probed(false));
    }

    #[test]
    fn words_a_later_version_adds_are_ignored() {
        let answer = probe_script("echo 'miso 0.3.0 for-tomorrow'", AMPLE);

        assert_eq!(answer.unwrap(), probed(true));
    }

    #[test]
    fn stderr_and_stdin_play_no_part() {
        // `cat` would wait for ever on an open standard input.
        let answer = probe_script("cat; echo noise >&2; echo 'miso 0.3.0'", AMPLE);

        assert_eq!(answer.unwrap(), probed(true));
    }

    #[test]
    fn a_hanging_binary_is_killed_and_reaped_at_the_timeout() {
        let dir = TempDir::new().unwrap();
        let pid = dir.path().join("pid");
        let body = format!("trap '' TERM\necho $$ > '{}'\nexec sleep 60", pid.display());
        let exe = binary(&dir, &body);

        // A busy machine may take seconds to start the shell, which must have written its pid.
        for seconds in [1, 5, 25] {
            let timeout = Duration::from_secs(seconds);
            let started = Instant::now();
            let answer = probe(&exe, timeout);
            assert!(matches!(answer, Err(ProbeError::TimedOut(_))), "{answer:?}");
            assert!(started.elapsed() < timeout + AMPLE);
            if std::fs::read_to_string(&pid).is_ok_and(|pid| !pid.is_empty()) {
                break;
            }
        }

        let pid: libc::pid_t = std::fs::read_to_string(pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal 0 only asks whether the process exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "still there or unreaped");
    }

    #[test]
    fn a_grandchild_holding_stdout_cannot_outlive_the_timeout() {
        let started = Instant::now();

        let answer = probe_script("sleep 30 &\necho 'miso 0.3.0'", SHORT);

        assert!(matches!(answer, Err(ProbeError::TimedOut(_))), "{answer:?}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn endless_output_is_cut_off_before_the_timeout() {
        let started = Instant::now();

        let answer = probe_script("exec yes", AMPLE);

        assert!(
            matches!(answer, Err(ProbeError::TooMuchOutput)),
            "{answer:?}"
        );
        assert!(started.elapsed() < AMPLE);
    }

    #[test]
    fn a_file_that_is_not_executable_is_not_run() {
        let dir = TempDir::new().unwrap();
        let exe = dir.path().join("miso");
        std::fs::write(&exe, "#!/bin/sh\necho 'miso 0.3.0'\n").unwrap();

        let answer = probe(&exe, AMPLE);

        assert!(matches!(answer, Err(ProbeError::NotRun(_))), "{answer:?}");
    }

    #[test]
    fn a_failing_binary_is_refused_whatever_it_prints() {
        let answer = probe_script("echo 'miso 0.3.0'; exit 3", AMPLE);

        assert!(matches!(answer, Err(ProbeError::Failed(_))), "{answer:?}");
    }

    #[test]
    fn unexpected_output_is_quoted_in_the_reason() {
        for body in ["echo 'git 0.3.0'", "echo 'miso next'", "true"] {
            let answer = probe_script(body, AMPLE);

            assert!(
                matches!(answer, Err(ProbeError::Unexpected(_))),
                "{body}: {answer:?}"
            );
        }
        let reason = probe_script("echo 'git 0.3.0'", AMPLE).unwrap_err();
        assert_eq!(
            reason.to_string(),
            r#"the binary answered --version with "git 0.3.0", which is not a Miso version"#
        );
    }

    #[test]
    fn a_long_unexpected_answer_is_not_quoted_in_full() {
        let reason = probe_script("printf '%2000s' x | tr ' ' x", AMPLE).unwrap_err();

        assert!(reason.to_string().len() < 200, "{reason}");
    }
}
