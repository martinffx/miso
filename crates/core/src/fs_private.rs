//! Private files and directories: `0700` directories, `0600` files, symbolic links refused
//! (ADR-0002), and the exclusive `flock` that guards a file against a second process. Shared by
//! the Session Log, the auth store and the Daemon's runtime files, whose directory `runtime_dir` resolves.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Takes the exclusive lock on `file` without waiting for a holder. A holder that has just let go
/// can still show for a moment: a child process forked by this process in that instant keeps the
/// open file until it execs. So a refused lock is retried briefly before it is reported.
pub fn flock_exclusive(file: &File) -> io::Result<()> {
    const ATTEMPTS: u32 = 20;
    let mut attempt = 1;
    loop {
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock || attempt == ATTEMPTS {
            return Err(error);
        }
        attempt += 1;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Whether `file` is still the file at `path`, by device and inode.
pub fn holds_path(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let held = file.metadata()?;
    match std::fs::symlink_metadata(path) {
        Ok(current) => Ok(current.dev() == held.dev() && current.ino() == held.ino()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn create_private_directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub fn repair_private_directory(path: &Path) -> io::Result<()> {
    repair_private_permissions(path, 0o700)
}

pub fn repair_private_file(path: &Path) -> io::Result<()> {
    repair_private_permissions(path, 0o600)
}

fn repair_private_permissions(path: &Path, mode: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to repair permissions on symbolic link",
        ));
    }
    if metadata.permissions().mode() & 0o7777 != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Sets an open file to `0600`, so the file repaired is the one held, whatever its path now names.
pub fn repair_open_file(file: &File) -> io::Result<()> {
    if file.metadata()?.permissions().mode() & 0o7777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Reads the private file at `path`, set to `0600` first. The link check, the repair and the read
/// are all on one open file, so nothing can be swapped in between them.
pub fn read_private_file(path: &Path) -> io::Result<String> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(libc::ELOOP) => io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to read through a symbolic link",
            ),
            _ => error,
        })?;
    repair_open_file(&file)?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    Ok(contents)
}

/// Replaces the private file at `path` whole. A missing directory is created `0700`; an existing
/// one keeps its permissions.
pub fn replace_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    reject_symlink(path)?;
    if let Some(dir) = path.parent() {
        create_private_directory(dir)?;
    }
    write_atomically(path, bytes)
}

/// Writes `path` as a `0600` temporary file beside it, synced and then renamed into place, so a
/// reader or a crash sees the old contents or the new.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// A new executable written beside the one it is to replace, synced and closed, so that it can
/// be run before it takes that one's place. Dropping it removes it.
pub struct StagedExecutable(tempfile::TempPath);

impl StagedExecutable {
    pub fn beside(target: &Path, bytes: &[u8]) -> io::Result<Self> {
        let dir = target.parent().unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::Builder::new()
            .prefix(".miso-update-")
            .tempfile_in(dir)?;
        temp.write_all(bytes)?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
        temp.as_file().sync_all()?;
        Ok(Self(temp.into_temp_path()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Renames it over `target`, so the path holds the old file or this one, never a part.
    pub fn replace(self, target: &Path) -> io::Result<()> {
        self.0.persist(target).map_err(|error| error.error)
    }
}

pub fn reject_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to replace symbolic link",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// An XDG base directory value, only when it is absolute; an empty or relative one is ignored, as
/// the XDG spec says.
pub fn absolute(path: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| path.is_absolute())
}

/// Miso's state directory, as the environment gives it.
pub(crate) fn state_dir() -> PathBuf {
    state_dir_from(
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Miso's state directory: `$XDG_STATE_HOME/miso`, else `~/.local/state/miso`. Holds the log.
pub(crate) fn state_dir_from(xdg_state_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    absolute(xdg_state_home)
        .or_else(|| home.map(|home| home.join(".local").join("state")))
        .unwrap_or_else(|| PathBuf::from(".local/state"))
        .join("miso")
}

/// Miso's cache directory: `$XDG_CACHE_HOME/miso`, else `~/.cache/miso`. Holds the Model Catalog.
pub(crate) fn cache_dir_from(xdg_cache_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    absolute(xdg_cache_home)
        .or_else(|| home.map(|home| home.join(".cache")))
        .unwrap_or_else(|| PathBuf::from(".cache"))
        .join("miso")
}

/// The Daemon's runtime directory: `$XDG_RUNTIME_DIR/miso`, else the state directory. It holds
/// the socket and the instance lock. An empty or relative XDG variable is ignored, as the XDG
/// spec says.
pub fn runtime_dir() -> PathBuf {
    runtime_dir_from(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn runtime_dir_from(
    xdg_runtime_dir: Option<PathBuf>,
    xdg_state_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    match absolute(xdg_runtime_dir) {
        Some(runtime) => runtime.join("miso"),
        None => state_dir_from(absolute(xdg_state_home), home),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_dir_prefers_xdg_cache_home() {
        let path = cache_dir_from(Some("/tmp/xdg-cache".into()), Some("/Users/tester".into()));
        assert_eq!(path, PathBuf::from("/tmp/xdg-cache/miso"));
    }

    #[test]
    fn cache_dir_falls_back_to_home_cache() {
        let path = cache_dir_from(None, Some("/Users/tester".into()));
        assert_eq!(path, PathBuf::from("/Users/tester/.cache/miso"));
    }

    #[test]
    fn empty_or_relative_xdg_state_and_cache_homes_fall_back_to_home() {
        let home = Some(PathBuf::from("/Users/tester"));
        for bad in ["", "relative/dir"] {
            assert_eq!(
                state_dir_from(Some(bad.into()), home.clone()),
                PathBuf::from("/Users/tester/.local/state/miso"),
                "state {bad:?}"
            );
            assert_eq!(
                cache_dir_from(Some(bad.into()), home.clone()),
                PathBuf::from("/Users/tester/.cache/miso"),
                "cache {bad:?}"
            );
        }
    }

    #[test]
    fn runtime_dir_prefers_xdg_runtime_dir() {
        let path = runtime_dir_from(
            Some("/run/user/1000".into()),
            Some("/tmp/xdg-state".into()),
            Some("/Users/tester".into()),
        );
        assert_eq!(path, PathBuf::from("/run/user/1000/miso"));
    }

    #[test]
    fn runtime_dir_falls_back_to_xdg_state_home() {
        let path = runtime_dir_from(
            None,
            Some("/tmp/xdg-state".into()),
            Some("/Users/tester".into()),
        );
        assert_eq!(path, PathBuf::from("/tmp/xdg-state/miso"));
    }

    #[test]
    fn runtime_dir_falls_back_to_home_local_state() {
        let path = runtime_dir_from(None, None, Some("/Users/tester".into()));
        assert_eq!(path, PathBuf::from("/Users/tester/.local/state/miso"));
    }

    #[test]
    fn empty_or_relative_xdg_directories_are_ignored() {
        let home = Some(PathBuf::from("/Users/tester"));
        for bad in ["", "relative/run"] {
            let path = runtime_dir_from(
                Some(bad.into()),
                Some("/tmp/xdg-state".into()),
                home.clone(),
            );
            assert_eq!(
                path,
                PathBuf::from("/tmp/xdg-state/miso"),
                "runtime {bad:?}"
            );
            let path = runtime_dir_from(None, Some(bad.into()), home.clone());
            assert_eq!(
                path,
                PathBuf::from("/Users/tester/.local/state/miso"),
                "state {bad:?}"
            );
        }
    }

    fn open(path: &Path) -> File {
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .unwrap()
    }

    #[test]
    fn a_second_exclusive_lock_on_the_same_file_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let first = open(&path);
        flock_exclusive(&first).unwrap();

        let second = open(&path);
        let error = flock_exclusive(&second).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);

        drop(first);
        flock_exclusive(&second).unwrap();
    }

    #[test]
    fn a_lock_on_a_replaced_or_removed_file_does_not_hold_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let file = open(&path);
        assert!(holds_path(&file, &path).unwrap());

        fs::remove_file(&path).unwrap();
        assert!(!holds_path(&file, &path).unwrap());

        fs::write(&path, b"").unwrap();
        assert!(!holds_path(&file, &path).unwrap());
    }

    #[test]
    fn symbolic_links_are_refused_for_replacing_and_repairing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, b"").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        for error in [
            reject_symlink(&link).unwrap_err(),
            repair_private_file(&link).unwrap_err(),
            repair_private_directory(&link).unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        reject_symlink(&target).unwrap();
        reject_symlink(&dir.path().join("absent")).unwrap();
    }

    #[test]
    fn a_private_file_is_read_and_repaired_but_never_through_a_symbolic_link() {
        let dir = tempfile::tempdir().unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let file = dir.path().join("f");
        fs::write(&file, "text").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();

        let error = read_private_file(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(mode(&file), 0o644);

        assert_eq!(read_private_file(&file).unwrap(), "text");
        assert_eq!(mode(&file), 0o600);

        let error = read_private_file(&dir.path().join("absent")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn private_directories_and_files_are_created_and_repaired_to_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        create_private_directory(&nested).unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o755)).unwrap();
        repair_private_directory(&nested).unwrap();
        assert_eq!(
            fs::metadata(&nested).unwrap().permissions().mode() & 0o7777,
            0o700
        );

        let file = nested.join("f");
        fs::write(&file, b"").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        repair_private_file(&file).unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }
}
