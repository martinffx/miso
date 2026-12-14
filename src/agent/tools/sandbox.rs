//! The shell sandbox: what a sandboxed Shell Call may write, reach and read.
//!
//! `policy` is pure data built once per Session; the backends turn it into a
//! Seatbelt profile or a bubblewrap argv.

// The backends that consume the policy land in later tasks.
#[allow(dead_code)]
pub(crate) mod policy;
