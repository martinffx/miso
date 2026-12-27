//! The call plan: where a Shell Call runs, decided from whether a Sandbox is active and the
//! call's containment. Whether it may run is the permissions' question, not this one. Pure.

use crate::agent::tools::shell_input::{Containment, ShellErrorCode, ShellParseError};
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

/// Where a call runs. The spawn turns it into a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    Sandboxed,
    Unsandboxed,
}

/// Where one allowed Shell Call runs; `active` is whether a Sandbox is (not with mode `off`, or
/// no backend). An Unsandboxed Request is an error without one, because the model is only told
/// about `unsandboxed` when a Sandbox is active.
pub(crate) fn plan_call(active: bool, containment: &Containment) -> Result<Run, ShellParseError> {
    match (containment, active) {
        (Containment::Sandboxed, true) => Ok(Run::Sandboxed),
        (Containment::Sandboxed, false) | (Containment::Unsandboxed(_), true) => {
            Ok(Run::Unsandboxed)
        }
        (Containment::Unsandboxed(_), false) => Err(ShellParseError {
            code: ShellErrorCode::InvalidArguments,
            message: "unsandboxed is only accepted while a sandbox is active".into(),
        }),
    }
}

#[cfg(test)]
mod tests;
