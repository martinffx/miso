//! The Sandbox a Session's Shell Tool runs under, and how a call's `Run` becomes a command.

use super::plan::{ActiveMode, Availability, CallPlan, Run, plan_call};
use super::policy::{SandboxPolicy, scrub_env};
use super::seatbelt::NonUtf8Path;
use super::{bwrap, seatbelt};
use crate::agent::shell::{Containment, ShellParseError};
use crate::agent::shell_permissions::Verdict;
use crate::config::{DirectoryTrust, SandboxMode};
use crate::project::ClientEnv;
use std::io;
use std::path::Path;
use tokio::process::Command;

/// The Sandbox of one Session. A policy exists only while a backend is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellSandbox {
    /// Mode `off`: nothing was probed.
    Off,
    /// The mode asks for a Sandbox but no backend works; calls run as in `off`.
    Unavailable(String),
    Active {
        mode: ActiveMode,
        availability: Availability,
        policy: Box<SandboxPolicy>,
    },
}

impl ShellSandbox {
    /// `policy` runs only when a Sandbox is active, so `off` and a missing backend need none.
    pub(crate) fn new(
        mode: SandboxMode,
        availability: Availability,
        policy: impl FnOnce() -> io::Result<SandboxPolicy>,
    ) -> io::Result<Self> {
        let mode = match mode {
            SandboxMode::Off => return Ok(Self::Off),
            SandboxMode::On => ActiveMode::On,
            SandboxMode::Prompt => ActiveMode::Prompt,
        };
        match availability {
            Availability::Unavailable(reason) => Ok(Self::Unavailable(reason)),
            availability => Ok(Self::Active {
                mode,
                availability,
                policy: Box::new(policy()?),
            }),
        }
    }

    /// The mode while a Sandbox is active.
    pub(crate) fn active_mode(&self) -> Option<ActiveMode> {
        match self {
            Self::Active { mode, .. } => Some(*mode),
            Self::Off | Self::Unavailable(_) => None,
        }
    }

    /// The Directory Trust the policy was built with, while a Sandbox is active.
    pub(crate) fn active_trust(&self) -> Option<DirectoryTrust> {
        match self {
            Self::Active { policy, .. } => Some(policy.trust()),
            Self::Off | Self::Unavailable(_) => None,
        }
    }

    /// What the call needs and where it runs.
    pub(crate) fn plan(
        &self,
        containment: &Containment,
        verdict: Verdict,
    ) -> Result<CallPlan, ShellParseError> {
        plan_call(self.active_mode(), containment, verdict)
    }
}

/// A call's private temp dir (untrusted root): held until the child exits, then removed.
pub(crate) type Scratch = Option<tempfile::TempDir>;

/// A fresh 0700 dir under the canonical system temp dir, so its path is canonical too.
fn private_temp_dir() -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .prefix("miso-tmp")
        .tempdir_in(std::env::temp_dir().canonicalize()?)?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

impl Run {
    /// The command for `cmd` under `shell`. Unsandboxed keeps the full Client Environment
    /// (ADR-0001); Sandboxed goes through the backend with credentials scrubbed. A Sandboxed run
    /// that cannot be built is an error, never an unsandboxed command.
    ///
    /// In an untrusted root a Sandboxed call writes only a private temp dir, and TMPDIR names it:
    /// a fresh 0700 dir under the system temp dir, bound or allowed by the backend, and returned
    /// as the `Scratch` that the caller keeps until the child has exited; dropping it removes it. (TMPPREFIX points zsh's here-documents at it too.)
    pub(crate) fn command(
        self,
        sandbox: &ShellSandbox,
        shell: &Path,
        env: &ClientEnv,
        cmd: &str,
    ) -> io::Result<(Command, Scratch)> {
        match self {
            Self::Unsandboxed => {
                let mut command = Command::new(shell);
                command.arg("-c").arg(cmd).env_clear().envs(env.iter());
                Ok((command, None))
            }
            Self::Sandboxed => {
                let ShellSandbox::Active {
                    availability,
                    policy,
                    ..
                } = sandbox
                else {
                    return Err(io::Error::other("no sandbox is active"));
                };
                let (shell, cmd) = (shell.as_os_str(), cmd.as_ref());
                if matches!(availability, Availability::Unavailable(_)) {
                    return Err(io::Error::other("the sandbox backend is unavailable"));
                }
                let scratch = (policy.trust() == DirectoryTrust::Untrusted)
                    .then(private_temp_dir)
                    .transpose()?;
                let tmpdir = scratch.as_ref().map(tempfile::TempDir::path);
                let argv = match availability {
                    Availability::Seatbelt => seatbelt::argv(policy, tmpdir, shell, cmd).map_err(
                        |NonUtf8Path(path)| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "sandbox profile cannot name the non-UTF-8 path {}",
                                    path.display()
                                ),
                            )
                        },
                    )?,
                    Availability::Bubblewrap(program) => {
                        let policy = policy.without_vanished_absent_dirs();
                        bwrap::argv(&policy, tmpdir, program, shell, cmd)
                    }
                    Availability::Unavailable(_) => unreachable!("rejected above"),
                };
                let mut command = Command::new(argv.program);
                command
                    .args(argv.args)
                    .env_clear()
                    .envs(scrub_env(env).iter());
                if let Some(seccomp) = &argv.seccomp {
                    super::seccomp::attach(command.as_std_mut(), seccomp)?;
                }
                if let Some(tmpdir) = tmpdir {
                    // zsh makes here-document files under TMPPREFIX, not TMPDIR, so it needs
                    // the private dir too. (macOS's bash 3.2 always uses /tmp and cannot.)
                    command.env("TMPPREFIX", tmpdir.join("zsh"));
                    command.env("TMPDIR", tmpdir);
                }
                Ok((command, scratch))
            }
        }
    }
}

#[cfg(test)]
mod tests;
