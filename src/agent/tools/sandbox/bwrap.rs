//! The bubblewrap backend: a policy and a command become a `bwrap` argv. Pure.

use super::Argv;
use super::policy::{SandboxPolicy, SecretKind};
use std::ffi::{OsStr, OsString};
use std::path::Path;

/// `program` (the `bwrap` the probe resolved) with the policy's binds, masks and namespaces around
/// `shell -c cmd`.
pub(crate) fn argv(policy: &SandboxPolicy, program: &Path, shell: &OsStr, cmd: &OsStr) -> Argv {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |parts: &[&OsStr]| args.extend(parts.iter().map(|part| (*part).to_owned()));

    push(&["--ro-bind".as_ref(), "/".as_ref(), "/".as_ref()]);
    push(&["--dev".as_ref(), "/dev".as_ref()]);
    push(&["--proc".as_ref(), "/proc".as_ref()]);

    // Roots and files may not exist yet, so `--bind-try`.
    for path in policy.write_roots().iter().chain(policy.write_files()) {
        push(&["--bind-try".as_ref(), path.as_os_str(), path.as_os_str()]);
    }

    // Protected Paths are read-only over the binds above. `-try`: one removed since the policy
    // was built must not abort every call. A missing one gets an empty read-only directory, so
    // creating it fails.
    let protected = policy.protected();
    for path in protected.present() {
        push(&["--ro-bind-try".as_ref(), path.as_os_str(), path.as_os_str()]);
    }
    for path in protected.absent_dirs() {
        push(&[
            "--perms".as_ref(),
            "555".as_ref(),
            "--tmpfs".as_ref(),
            path.as_os_str(),
            "--remount-ro".as_ref(),
            path.as_os_str(),
        ]);
    }

    // Masks come after every bind so they win.
    for secret in policy.secrets() {
        match secret.kind {
            SecretKind::Dir => push(&["--tmpfs".as_ref(), secret.path.as_os_str()]),
            SecretKind::File => push(&[
                "--ro-bind".as_ref(),
                "/dev/null".as_ref(),
                secret.path.as_os_str(),
            ]),
        }
    }
    if let Some(runtime_dir) = policy.runtime_dir() {
        push(&["--tmpfs".as_ref(), runtime_dir.as_os_str()]);
    }

    push(&[
        "--new-session".as_ref(),
        "--unshare-net".as_ref(),
        "--unshare-pid".as_ref(),
        "--die-with-parent".as_ref(),
        "--chdir".as_ref(),
        policy.root().as_os_str(),
        "--".as_ref(),
        shell,
        "-c".as_ref(),
        cmd,
    ]);

    Argv {
        program: program.into(),
        args,
    }
}

#[cfg(test)]
mod tests;
