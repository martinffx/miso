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

/// A temp dir under `target/`, outside every system temp dir (`/tmp` is itself a write root,
/// so a test dir there would be pruned into it).
#[cfg(test)]
pub(crate) fn target_dir() -> tempfile::TempDir {
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target).unwrap();
    tempfile::tempdir_in(target).unwrap()
}
