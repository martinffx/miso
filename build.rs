//! Sets `MISO_BUILD_COMMIT` to the git short commit this build was made from, with
//! `-dirty.<unix seconds>` when build.rs, Cargo.toml, Cargo.lock or src have changes or new
//! (untracked) files, carrying the time the script ran, or `unknown` when git or the repository is
//! unavailable (a crates.io or tarball build). The Daemon's `hello` carries it with the package version, so a
//! rebuilt binary is told apart from a Daemon of the same version number.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// What a build's commit reads as when git cannot say.
const UNKNOWN: &str = "unknown";

fn main() {
    println!("cargo:rustc-env=MISO_BUILD_COMMIT={}", build_commit());
    // Edits to the sources change the dirty marker without touching git's own files.
    for input in ["build.rs", "Cargo.toml", "Cargo.lock", "src"] {
        println!("cargo:rerun-if-changed={input}");
    }
    for path in git_files() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Runs `git` with `args` in the package directory and returns its trimmed stdout, if it
/// succeeded.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Whether the package directory is the top of a git work tree, so a package unpacked inside some
/// other repository does not report that repository's commit.
fn owns_repository() -> bool {
    let (Some(top), Ok(manifest)) = (
        git(&["rev-parse", "--show-toplevel"]),
        std::env::var("CARGO_MANIFEST_DIR"),
    ) else {
        return false;
    };
    matches!(
        (Path::new(&top).canonicalize(), Path::new(&manifest).canonicalize()),
        (Ok(top), Ok(manifest)) if top == manifest
    )
}

fn build_commit() -> String {
    if !owns_repository() {
        return UNKNOWN.into();
    }
    let Some(commit) = git(&["rev-parse", "--short", "HEAD"]).filter(|commit| !commit.is_empty())
    else {
        return UNKNOWN.into();
    };
    // Only what the build reads counts, so editing a document does not make the build dirty.
    let dirty = git(&[
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--",
        "build.rs",
        "Cargo.toml",
        "Cargo.lock",
        "src",
    ])
    .is_none_or(|changes| !changes.is_empty());
    if dirty {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        format!("{commit}-dirty.{secs}")
    } else {
        commit
    }
}

/// The files whose change moves the commit: HEAD, the branch it names, the packed refs and the
/// index. A linked worktree keeps some of them outside the package directory. Missing files are
/// left out, because cargo reruns a build script on every build for a path that does not exist.
fn git_files() -> Vec<PathBuf> {
    if !owns_repository() {
        return Vec::new();
    }
    let mut names = vec![
        "HEAD".to_owned(),
        "index".to_owned(),
        "packed-refs".to_owned(),
    ];
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        names.push(branch);
    }
    names
        .iter()
        .filter_map(|name| git(&["rev-parse", "--git-path", name]))
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect()
}
