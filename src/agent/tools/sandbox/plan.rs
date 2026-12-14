//! The call plan: what a Shell Call needs before it runs and where it runs, decided from the
//! Sandbox Mode, the backend's availability, the call's containment and the Permission Rules'
//! verdict. Pure.

use crate::agent::shell::{Containment, Justification, ShellErrorCode, ShellParseError};
use crate::agent::shell_permissions::Verdict;
use crate::config::SandboxMode;
use std::path::PathBuf;

/// Which backend can sandbox a call here, found once by probing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Availability {
    Seatbelt,
    /// The absolute path of the `bwrap` the probe ran; the spawn runs the same one.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Bubblewrap(PathBuf),
    Unavailable(String),
}

/// Where a call runs. The spawn turns it into a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    Sandboxed,
    Unsandboxed,
}

/// What a call needs before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Nothing: the Sandbox contains the call.
    Open,
    /// The Permission Rules decide, as before the Sandbox.
    Rules(Verdict),
    /// An Unsandboxed Request: only the user may approve it, with no rule offered.
    UserOnly(Justification),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallPlan {
    pub(crate) gate: Gate,
    pub(crate) run: Run,
}

/// Plans one Shell Call. An Unsandboxed Request is an error while no Sandbox is active, because
/// the model is only told about `unsandboxed` when one is.
pub(crate) fn plan_call(
    mode: SandboxMode,
    availability: &Availability,
    containment: &Containment,
    verdict: Verdict,
) -> Result<CallPlan, ShellParseError> {
    let active = mode != SandboxMode::Off && !matches!(availability, Availability::Unavailable(_));
    let (gate, run) = match (containment, active) {
        (Containment::Unsandboxed(reason), true) => {
            (Gate::UserOnly(reason.clone()), Run::Unsandboxed)
        }
        (Containment::Unsandboxed(_), false) => {
            return Err(ShellParseError {
                code: ShellErrorCode::InvalidArguments,
                message: "unsandboxed is only accepted while a sandbox is active".into(),
            });
        }
        (Containment::Sandboxed, true) if mode == SandboxMode::On => (Gate::Open, Run::Sandboxed),
        (Containment::Sandboxed, true) => (Gate::Rules(verdict), Run::Sandboxed),
        (Containment::Sandboxed, false) => (Gate::Rules(verdict), Run::Unsandboxed),
    };
    Ok(CallPlan { gate, run })
}

#[cfg(test)]
mod tests;
