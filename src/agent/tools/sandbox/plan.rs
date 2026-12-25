//! The call plan: what a Shell Call needs before it runs and where it runs, decided from the
//! active Sandbox (if any), the call's containment and the Permission Rules' verdict. Pure.

use crate::agent::shell::{Containment, Justification, ShellErrorCode, ShellParseError};
use crate::agent::shell_permissions::Verdict;
use std::path::PathBuf;

/// A backend that works here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Backend {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Seatbelt,
    /// The absolute path of the `bwrap` the probe ran; the spawn runs the same one.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Bubblewrap(PathBuf),
}

/// Whether any backend can sandbox a call here, found once by probing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Availability {
    Available(Backend),
    /// Why none works.
    Unavailable(String),
}

/// The modes that sandbox calls: `Off` and a missing backend have no active Sandbox at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveMode {
    /// Sandboxed without a prompt.
    On,
    /// Gated by the rules, then sandboxed.
    Prompt,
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

/// Plans one Shell Call; `active` is `None` while no Sandbox is active (mode `off`, or no
/// backend). An Unsandboxed Request is an error then, because the model is only told about
/// `unsandboxed` when a Sandbox is active.
pub(crate) fn plan_call(
    active: Option<ActiveMode>,
    containment: &Containment,
    verdict: Verdict,
) -> Result<CallPlan, ShellParseError> {
    let (gate, run) = match (containment, active) {
        (Containment::Unsandboxed(reason), Some(_)) => {
            (Gate::UserOnly(reason.clone()), Run::Unsandboxed)
        }
        (Containment::Unsandboxed(_), None) => {
            return Err(ShellParseError {
                code: ShellErrorCode::InvalidArguments,
                message: "unsandboxed is only accepted while a sandbox is active".into(),
            });
        }
        (Containment::Sandboxed, Some(ActiveMode::On)) => (Gate::Open, Run::Sandboxed),
        (Containment::Sandboxed, Some(ActiveMode::Prompt)) => {
            (Gate::Rules(verdict), Run::Sandboxed)
        }
        (Containment::Sandboxed, None) => (Gate::Rules(verdict), Run::Unsandboxed),
    };
    Ok(CallPlan { gate, run })
}

#[cfg(test)]
mod tests;
