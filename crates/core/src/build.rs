//! Which build of Miso this process is. The binary makes it once at startup and passes it in:
//! library crates never read the build identity (ADR-0025).

use std::io;
use std::path::{Path, PathBuf};

use semver::Version;

pub mod probe;

/// A build of Miso and where its executable is. `exe` is recorded at startup with symlinks
/// resolved, and stands in for every later `current_exe()`, which on Linux reads
/// `miso (deleted)` once the file has been replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Build {
    /// Built by anyone but the release workflow.
    Source { exe: PathBuf },
    /// Published by the release workflow for `target`.
    Release {
        version: Version,
        target: String,
        exe: PathBuf,
    },
}

impl Build {
    /// `release_target` is the marker the release workflow compiles in; without it this is a
    /// source build.
    pub fn new(release_target: Option<&str>, version: Version, exe: &Path) -> io::Result<Self> {
        let exe = exe.canonicalize()?;
        Ok(match release_target {
            Some(target) => Self::Release {
                version,
                target: target.into(),
                exe,
            },
            None => Self::Source { exe },
        })
    }

    pub fn exe(&self) -> &Path {
        match self {
            Self::Source { exe } | Self::Release { exe, .. } => exe,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version() -> Version {
        Version::new(0, 3, 0)
    }

    fn exe() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().canonicalize().unwrap().join("miso");
        std::fs::write(&exe, "").unwrap();
        (dir, exe)
    }

    #[test]
    fn a_build_without_the_marker_is_source() {
        let (_dir, exe) = exe();

        let build = Build::new(None, version(), &exe).unwrap();

        assert_eq!(build, Build::Source { exe });
    }

    #[test]
    fn a_build_with_the_marker_is_a_release_for_its_target() {
        let (_dir, exe) = exe();

        let build = Build::new(Some("aarch64-apple-darwin"), version(), &exe).unwrap();

        assert_eq!(
            build,
            Build::Release {
                version: version(),
                target: "aarch64-apple-darwin".into(),
                exe,
            }
        );
    }

    #[test]
    fn the_recorded_path_has_its_symlinks_resolved() {
        let (dir, exe) = exe();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&exe, &link).unwrap();

        let build = Build::new(None, version(), &link).unwrap();

        assert_eq!(build.exe(), exe);
    }
}
