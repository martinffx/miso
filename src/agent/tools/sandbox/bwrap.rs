//! The bubblewrap backend: a policy and a command become a `bwrap` argv. Pure.

use super::Argv;
use super::policy::{SandboxPolicy, SecretKind};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `scratch` is an untrusted call's private temp dir (canonical, made by the caller): its one
/// write bind. `program` (the `bwrap` the probe resolved) with the policy's binds, masks and namespaces around
/// `shell -c cmd`.
pub(crate) fn argv(
    policy: &SandboxPolicy,
    scratch: Option<&Path>,
    program: &Path,
    shell: &OsStr,
    cmd: &OsStr,
) -> Argv {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |parts: &[&OsStr]| args.extend(parts.iter().map(|part| (*part).to_owned()));

    push(&["--ro-bind".as_ref(), "/".as_ref(), "/".as_ref()]);
    push(&["--dev".as_ref(), "/dev".as_ref()]);
    push(&["--proc".as_ref(), "/proc".as_ref()]);

    // Roots and files may not exist yet, so `--bind-try`.
    for path in policy.write_roots().iter().chain(policy.write_files()) {
        push(&["--bind-try".as_ref(), path.as_os_str(), path.as_os_str()]);
    }

    // An untrusted call writes only its private temp dir; the caller sets TMPDIR to it.
    if let Some(dir) = scratch {
        push(&["--bind".as_ref(), dir.as_os_str(), dir.as_os_str()]);
    }

    // The root and every ancestor of it or of a Protected Path under a write root become mount
    // points of their own, outermost first, so `rename(2)` of one fails with `EBUSY`: otherwise
    // `mv root x && cp -a x root` would leave a writable `.git` at the original path.
    for path in anchors(policy) {
        push(&["--bind-try".as_ref(), path.as_os_str(), path.as_os_str()]);
    }

    // Protected Paths are read-only over the binds above. `-try`: one removed since the policy
    // was built must not abort every call. A missing one gets an empty read-only directory, so
    // creating it fails. `bwrap` would abort the call making that mount point outside a write
    // root (`/` or a Protected Path is read-only), where the command can't create it either.
    // Under a write root it can usually, not always, be made: a missing write root, or a parent
    // that is a dangling link, still aborts the call (ADR-0018 records it).
    let protected = policy.protected();
    for path in protected.present() {
        push(&["--ro-bind-try".as_ref(), path.as_os_str(), path.as_os_str()]);
    }
    let creatable = |path: &&PathBuf| {
        let under = |dirs: &[PathBuf]| dirs.iter().any(|dir| path.starts_with(dir));
        under(policy.write_roots()) && !under(protected.present())
    };
    for path in protected.absent_dirs().iter().filter(creatable) {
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

    let seccomp_fd = super::seccomp::SECCOMP_FD.to_string();
    push(&[
        "--new-session".as_ref(),
        "--unshare-net".as_ref(),
        "--unshare-pid".as_ref(),
        "--die-with-parent".as_ref(),
        "--chdir".as_ref(),
        policy.root().as_os_str(),
        "--seccomp".as_ref(),
        seccomp_fd.as_ref(),
        "--".as_ref(),
        shell,
        "-c".as_ref(),
        cmd,
    ]);

    Argv {
        program: program.into(),
        args,
        seccomp: Some(super::seccomp::program()),
    }
}

/// The root and the ancestors of it and of every Protected Path that lie strictly under a write
/// root (a write root is a mount already), outermost first and once each.
fn anchors(policy: &SandboxPolicy) -> Vec<&Path> {
    let protected = policy.protected();
    let below = protected
        .present()
        .iter()
        .chain(protected.absent_dirs())
        .flat_map(|path| path.ancestors().skip(1));
    let mut out: Vec<&Path> = Vec::new();
    for path in policy.root().ancestors().chain(below) {
        let under_write_root = policy
            .write_roots()
            .iter()
            .any(|write_root| path != write_root && path.starts_with(write_root));
        if under_write_root && !out.contains(&path) {
            out.push(path);
        }
    }
    out.sort_by_key(|path| path.components().count());
    out
}

#[cfg(test)]
mod tests;
