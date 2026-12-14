//! The only IO of the sandbox besides the spawn: finding a working backend, the git common
//! dir, and the startup check that tests and CI use to insist on a Sandbox.

use super::Argv;
use super::launch::ShellSandbox;
use super::plan::Availability;
use super::policy::SandboxPolicy;
use crate::config::SandboxMode;
use crate::git_command::run_git_with_timeout;
use crate::project::ClientEnv;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Set to `1` in the daemon's environment to make a missing backend a startup error.
pub(crate) const REQUIRE_SANDBOX_VAR: &str = "MISO_REQUIRE_SANDBOX";
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

static PROBED: OnceLock<Availability> = OnceLock::new();

/// The backend that works here, probed once per process by running its real argv with `true`.
/// The first call spawns a process, so never call it from an async runtime thread.
pub(crate) fn availability() -> Availability {
    PROBED.get_or_init(detect).clone()
}

/// What the probe found, if it has run; never probes.
pub(crate) fn cached_availability() -> Option<Availability> {
    PROBED.get().cloned()
}

#[cfg(target_os = "macos")]
fn detect() -> Availability {
    probe_with(|policy| {
        super::seatbelt::argv(policy, OsStr::new("/bin/sh"), OsStr::new("true"))
            .map_err(|path| format!("path {} is not UTF-8", path.0.display()))
    })
    .map_or_else(Availability::Unavailable, |()| Availability::Seatbelt)
}

#[cfg(target_os = "linux")]
fn detect() -> Availability {
    let Some(program) = resolve_program("bwrap", std::env::var_os("PATH").as_deref()) else {
        return Availability::Unavailable("bwrap was not found on PATH".into());
    };
    probe_with(|policy| {
        Ok(super::bwrap::argv(
            policy,
            &program,
            OsStr::new("/bin/sh"),
            OsStr::new("true"),
        ))
    })
    .map_or_else(Availability::Unavailable, |()| {
        Availability::Bubblewrap(program)
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn detect() -> Availability {
    Availability::Unavailable("no sandbox backend for this operating system".into())
}

/// Runs the argv `build` makes from a minimal policy (a temp root); `Err` is the reason.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn probe_with(build: impl FnOnce(&SandboxPolicy) -> Result<Argv, String>) -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|error| format!("no temp dir: {error}"))?;
    let policy = SandboxPolicy::new(
        root.path(),
        &ClientEnv::default(),
        None,
        &root.path().join("auth.json"),
        &root.path().join("run"),
    )
    .map_err(|error| format!("policy: {error}"))?;
    run_probe(&build(&policy)?, PROBE_TIMEOUT)
}

/// Runs `argv` once, killing it after `timeout`; a failure is its exit status and stderr.
fn run_probe(argv: &Argv, timeout: Duration) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;
    let name = argv.program.to_string_lossy();
    let mut child = std::process::Command::new(&argv.program)
        .args(&argv.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{name}: {error}"))?;
    // Drain stderr while waiting so a chatty probe cannot block on a full pipe.
    let mut pipe = child.stderr.take().ok_or("probe has no stderr")?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                // The reader is left to finish on its own: a grandchild may hold the pipe.
                let _ = child.kill();
                let _ = child.wait();
                return Err("probe timed out".into());
            }
            Err(error) => return Err(format!("{name}: {error}")),
        }
    };
    if status.success() {
        return Ok(());
    }
    let stderr = reader.join().unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr);
    let stderr: String = stderr.trim().chars().take(300).collect();
    Err(format!("probe exited with {status}: {stderr}"))
}

/// The absolute path of the executable `name` in `path` (a PATH value), as the first match.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn resolve_program(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path?)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            candidate.is_absolute()
                && std::fs::metadata(candidate)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// The canonical git common dir of `root`'s repository, where a worktree keeps its `.git` data.
pub(crate) fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let output = run_git_with_timeout(root, &["rev-parse", "--git-common-dir"], GIT_TIMEOUT)?;
    if !output.status.success() {
        return None;
    }
    let printed = String::from_utf8(output.stdout).ok()?;
    let printed = printed.trim();
    if printed.is_empty() {
        return None;
    }
    root.join(printed).canonicalize().ok()
}

/// A startup error when `require` asks for a Sandbox, the mode wants one and none works.
pub(crate) fn require_available(
    mode: SandboxMode,
    availability: &Availability,
    require: bool,
) -> io::Result<()> {
    match availability {
        Availability::Unavailable(reason) if require && mode != SandboxMode::Off => {
            Err(io::Error::other(format!(
                "{REQUIRE_SANDBOX_VAR}=1 but the shell sandbox is unavailable: {reason}"
            )))
        }
        _ => Ok(()),
    }
}

/// The Sandbox for a Session: `off` probes nothing, and the policy is built only when a backend
/// works.
pub(crate) fn shell_sandbox(
    mode: SandboxMode,
    workspace_root: &Path,
    env: &ClientEnv,
    auth_path: &Path,
    daemon_dir: &Path,
) -> io::Result<ShellSandbox> {
    if mode == SandboxMode::Off {
        return Ok(ShellSandbox::Off);
    }
    let availability = availability();
    let require = std::env::var_os(REQUIRE_SANDBOX_VAR).is_some_and(|v| v == "1");
    require_available(mode, &availability, require)?;
    ShellSandbox::new(mode, availability, || {
        SandboxPolicy::new(
            workspace_root,
            env,
            git_common_dir(workspace_root),
            auth_path,
            daemon_dir,
        )
    })
}

#[cfg(test)]
mod tests;
