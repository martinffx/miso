//! The Sandbox a Session's Shell Tool runs under, and how a call's `Run` becomes a command.

use super::plan::{Availability, CallPlan, Run, plan_call};
use super::policy::{SandboxPolicy, scrub_env};
use super::seatbelt::NonUtf8Path;
use super::{bwrap, seatbelt};
use crate::agent::shell::{Containment, ShellParseError};
use crate::agent::shell_permissions::Verdict;
use crate::config::SandboxMode;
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
        mode: SandboxMode,
        availability: Availability,
        policy: SandboxPolicy,
    },
}

impl ShellSandbox {
    /// `policy` runs only when a Sandbox is active, so `off` and a missing backend need none.
    pub(crate) fn new(
        mode: SandboxMode,
        availability: Availability,
        policy: impl FnOnce() -> io::Result<SandboxPolicy>,
    ) -> io::Result<Self> {
        match (mode, availability) {
            (SandboxMode::Off, _) => Ok(Self::Off),
            (_, Availability::Unavailable(reason)) => Ok(Self::Unavailable(reason)),
            (mode, availability) => Ok(Self::Active {
                mode,
                availability,
                policy: policy()?,
            }),
        }
    }

    /// The mode while a Sandbox is active.
    pub(crate) fn active_mode(&self) -> Option<SandboxMode> {
        match self {
            Self::Active { mode, .. } => Some(*mode),
            Self::Off | Self::Unavailable(_) => None,
        }
    }

    /// What the call needs and where it runs.
    pub(crate) fn plan(
        &self,
        containment: &Containment,
        verdict: Verdict,
    ) -> Result<CallPlan, ShellParseError> {
        // Without a backend the mode is irrelevant: `plan_call` treats it as not active.
        match self {
            Self::Off => plan_call(
                SandboxMode::Off,
                &Availability::Unavailable(String::new()),
                containment,
                verdict,
            ),
            Self::Unavailable(reason) => plan_call(
                SandboxMode::On,
                &Availability::Unavailable(reason.clone()),
                containment,
                verdict,
            ),
            Self::Active {
                mode, availability, ..
            } => plan_call(*mode, availability, containment, verdict),
        }
    }
}

impl Run {
    /// The command for `cmd` under `shell`. Unsandboxed keeps the full Client Environment
    /// (ADR-0001); Sandboxed goes through the backend with credentials scrubbed. A Sandboxed run
    /// that cannot be built is an error, never an unsandboxed command.
    pub(crate) fn command(
        self,
        sandbox: &ShellSandbox,
        shell: &Path,
        env: &ClientEnv,
        cmd: &str,
    ) -> io::Result<Command> {
        match self {
            Self::Unsandboxed => {
                let mut command = Command::new(shell);
                command.arg("-c").arg(cmd).env_clear().envs(env.iter());
                Ok(command)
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
                let argv = match availability {
                    Availability::Seatbelt => {
                        seatbelt::argv(policy, shell, cmd).map_err(|NonUtf8Path(path)| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "sandbox profile cannot name the non-UTF-8 path {}",
                                    path.display()
                                ),
                            )
                        })?
                    }
                    Availability::Bubblewrap(program) => bwrap::argv(policy, program, shell, cmd),
                    Availability::Unavailable(_) => {
                        return Err(io::Error::other("the sandbox backend is unavailable"));
                    }
                };
                let mut command = Command::new(argv.program);
                command
                    .args(argv.args)
                    .env_clear()
                    .envs(scrub_env(env).iter());
                Ok(command)
            }
        }
    }
}

#[cfg(test)]
mod tests;
