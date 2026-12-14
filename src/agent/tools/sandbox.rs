//! The shell sandbox: what a sandboxed Shell Call may write, reach and read.
//!
//! `policy` is pure data built once per Session; the backends turn it into a
//! Seatbelt profile or a bubblewrap argv.

use std::ffi::OsString;

pub(crate) mod bwrap;
pub(crate) mod launch;
pub(crate) mod plan;
pub(crate) mod policy;
pub(crate) mod probe;
pub(crate) mod seatbelt;

/// A program and its arguments, ready to spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Argv {
    pub(crate) program: OsString,
    pub(crate) args: Vec<OsString>,
}
