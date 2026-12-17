//! The Seatbelt backend: a policy and a command become a `sandbox-exec` argv. Pure.
//!
//! The profile is deny-by-default; the allow-list comes from the T0 spike in the
//! shell sandbox design.

use super::Argv;
use super::policy::{SandboxPolicy, SecretKind};
use crate::config::DirectoryTrust;
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// SBPL strings are UTF-8; a path that is not cannot be written into a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NonUtf8Path(pub(crate) PathBuf);

/// `sandbox-exec -p <profile> shell -c cmd`. `scratch` is the call's private temp dir, the one
/// write root of an untrusted policy (canonical, made by the caller).
pub(crate) fn argv(
    policy: &SandboxPolicy,
    scratch: Option<&Path>,
    shell: &OsStr,
    cmd: &OsStr,
) -> Result<Argv, NonUtf8Path> {
    Ok(Argv {
        program: SANDBOX_EXEC.into(),
        args: vec![
            "-p".into(),
            profile_for(policy, scratch)?.into(),
            shell.to_owned(),
            "-c".into(),
            cmd.to_owned(),
        ],
    })
}

/// The SBPL profile for `policy`.
fn profile_for(policy: &SandboxPolicy, scratch: Option<&Path>) -> Result<String, NonUtf8Path> {
    let mut out = String::from(
        r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read*)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-write*
  "#,
    );
    let scratch: Vec<PathBuf> = scratch.map(Path::to_path_buf).into_iter().collect();
    let subpaths = filters("subpath", &[policy.write_roots(), &scratch].concat())?;
    let literals = filters("literal", policy.write_files())?;
    out.push_str(&subpaths.join(" "));
    out.push_str("\n  ");
    if !literals.is_empty() {
        out.push_str(&literals.join(" "));
        out.push_str("\n  ");
    }
    out.push_str(
        r#"(literal "/dev/null") (literal "/dev/stdout") (literal "/dev/stderr") (literal "/dev/tty") (literal "/dev/zero")
  (regex #"^/dev/fd/"))
"#,
    );
    // Protected Paths come after the write allow so they win: no create, rename or write.
    let protected = policy.protected();
    let regexes = protected
        .present()
        .iter()
        .chain(protected.absent_dirs())
        .chain(protected.absent_files())
        .map(|path| protected_regex(path))
        .collect::<Result<Vec<_>, NonUtf8Path>>()?;
    if !regexes.is_empty() {
        let _ = writeln!(out, "(deny file-write*\n  {})", regexes.join(" "));
    }
    // The Workspace Root and every ancestor of a Protected Path or a secret cannot be renamed
    // away, or `mv root x` would put `x/.git` outside the regexes above, and `mv ~/.config
    // ~/.c2` would put `gh/hosts.yml` outside the secret denies below. Ancestors outside a write
    // root can't be renamed anyway, so denying them costs nothing.
    let below = protected
        .present()
        .iter()
        .chain(protected.absent_dirs())
        .chain(policy.secrets().iter().map(|secret| &secret.path));
    for path in anchors(policy.root(), below) {
        let _ = writeln!(
            out,
            "(deny file-write-unlink (require-all (literal {}) (vnode-type DIRECTORY)))",
            quoted(&path)?
        );
    }
    // An untrusted root gets no network at all, localhost included, as on Linux.
    if policy.trust() == DirectoryTrust::Trusted {
        out.push_str(
            r#"(allow network-bind network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
"#,
        );
    }

    // One unix-socket filter per path: two subpaths in one filter only honour the first.
    for (rule, side) in [("network-bind", "local"), ("network-outbound", "remote")] {
        for root in policy.socket_roots() {
            let path = quoted(root)?;
            let _ = writeln!(out, "(allow {rule} ({side} unix-socket (subpath {path})))");
        }
    }

    if !policy.secrets().is_empty() {
        let denied = policy
            .secrets()
            .iter()
            .map(|secret| {
                let kind = match secret.kind {
                    SecretKind::Dir => "subpath",
                    SecretKind::File => "literal",
                };
                Ok(format!("({kind} {})", quoted(&secret.path)?))
            })
            .collect::<Result<Vec<_>, NonUtf8Path>>()?;
        let _ = writeln!(out, "(deny file-read* file-write*\n  {})", denied.join(" "));
        // A unix socket is reached by connect, not by file access, so deny that too. One
        // filter per path, as for the allows above.
        for (rule, side) in [("network-bind", "local"), ("network-outbound", "remote")] {
            for secret in policy.secrets() {
                let filter = match secret.kind {
                    SecretKind::Dir => "subpath",
                    SecretKind::File => "literal",
                };
                let path = quoted(&secret.path)?;
                let _ = writeln!(out, "(deny {rule} ({side} unix-socket ({filter} {path})))");
            }
        }
    }

    // Fixed and last: on older macOS the ssh-agent listener sits under /private/tmp.
    out.push_str(
        r#"(deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))
"#,
    );
    Ok(out)
}

/// The Workspace Root and every ancestor directory of every Protected Path and secret, once each, `/` apart.
fn anchors<'a>(root: &Path, below: impl Iterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    for path in below {
        for ancestor in path.ancestors().skip(1) {
            if ancestor.parent().is_some() && !out.iter().any(|seen| seen == ancestor) {
                out.push(ancestor.to_path_buf());
            }
        }
    }
    out
}

fn filters(kind: &str, paths: &[PathBuf]) -> Result<Vec<String>, NonUtf8Path> {
    paths
        .iter()
        .map(|path| Ok(format!("({kind} {})", quoted(path)?)))
        .collect()
}

/// An SBPL regex filter matching `path` and everything under it. The path is regex-escaped, so
/// metacharacters in it (`.`, `+`) match themselves; inside `#"..."` only `"` needs a backslash.
fn protected_regex(path: &Path) -> Result<String, NonUtf8Path> {
    let text = path
        .to_str()
        .ok_or_else(|| NonUtf8Path(path.to_path_buf()))?;
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    Ok(format!(r#"(regex #"^{out}(/.*)?$")"#))
}

/// A path as an SBPL double-quoted string.
fn quoted(path: &Path) -> Result<String, NonUtf8Path> {
    let text = path
        .to_str()
        .ok_or_else(|| NonUtf8Path(path.to_path_buf()))?;
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    Ok(out)
}

#[cfg(test)]
mod tests;
