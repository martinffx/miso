//! The shell sandbox: what a sandboxed Shell Call may write, reach and read.
//!
//! `policy` is pure data built once per Session; the backends turn it into a
//! Seatbelt profile or a bubblewrap argv.

use std::ffi::OsString;

pub(crate) mod bwrap;
pub(crate) mod hooks_read;
pub(crate) mod launch;
pub(crate) mod plan;
pub(crate) mod policy;
pub(crate) mod probe;
mod repo;
pub(crate) mod seatbelt;
pub(crate) mod seccomp;

/// A program and its arguments, ready to spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Argv {
    pub(crate) program: OsString,
    pub(crate) args: Vec<OsString>,
    /// A seccomp-bpf program to place on fd 3 in the child (bwrap `--seccomp 3`).
    pub(crate) seccomp: Option<Vec<u8>>,
}

/// A temp dir under `target/`, outside every system temp dir (`/tmp` is itself a write root,
/// so a test dir there would be pruned into it).
#[cfg(test)]
pub(crate) fn target_dir() -> tempfile::TempDir {
    // This crate is at `crates/agent/tools`, three folders below the workspace's `target/`.
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let target = workspace.join("target");
    std::fs::create_dir_all(&target).unwrap();
    tempfile::tempdir_in(target).unwrap()
}
