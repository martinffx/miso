//! Finds the latest release and swaps it in for the installed binary. What is downloaded is not
//! trusted: it is bounded in size and time, and nothing is unpacked before its checksum matched.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::read::GzDecoder;
use miso_core::build::probe::{ProbeError, Probed, probe};
use miso_core::fs_private::{StagedExecutable, flock_exclusive};
use reqwest::header::LOCATION;
use reqwest::{Client, redirect};
use semver::Version;
use sha2::{Digest, Sha256};

/// Where releases are published.
pub const RELEASES: &str = "https://github.com/martinffx/miso/releases";

const LOCK_FILE: &str = ".miso-update.lock";
const BINARY: &str = "miso";
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 10;
/// Several times what a release is.
const MAX_ARCHIVE: u64 = 128 << 20;
const MAX_BINARY: u64 = 256 << 20;
const MAX_CHECKSUM: u64 = 1024;

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("the download failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("the release server gave an unexpected answer: {0}")]
    UnexpectedAnswer(String),
    #[error("the download is larger than {0} bytes")]
    TooLarge(u64),
    #[error("the download does not match its checksum")]
    Checksum,
    #[error("the archive cannot be read: {0}")]
    Archive(io::Error),
    #[error("the archive holds no `miso` file")]
    NoBinary,
    #[error("the downloaded binary says it is {0}")]
    WrongVersion(Version),
    #[error("another miso is installing an update")]
    Busy,
    #[error(
        "cannot write to {dir}: {source}. Make it writable, or install again with: \
         curl -LsSf {RELEASES}/latest/download/miso-installer.sh | sh",
        dir = dir.display()
    )]
    Unwritable { dir: PathBuf, source: io::Error },
    #[error(transparent)]
    Probe(#[from] ProbeError),
    #[error("the install was stopped: {0}")]
    Stopped(#[from] tokio::task::JoinError),
}

/// The releases published at one place. Requests carry no identifiers.
pub struct Releases {
    base: String,
    max_archive: u64,
    max_binary: u64,
}

impl Releases {
    /// `base` is [`RELEASES`], or a fake of it in a test.
    pub fn new(base: &str) -> Self {
        Self {
            base: base.into(),
            max_archive: MAX_ARCHIVE,
            max_binary: MAX_BINARY,
        }
    }

    /// The version of the latest release, read from where `latest` redirects to. `None` when
    /// none is published.
    pub async fn latest(&self) -> Result<Option<Version>, ReleaseError> {
        let client = client(redirect::Policy::none(), CHECK_TIMEOUT)?;
        let response = client.get(format!("{}/latest", self.base)).send().await?;
        let location = response
            .status()
            .is_redirection()
            .then(|| response.headers().get(LOCATION)?.to_str().ok())
            .flatten();
        let unexpected = || {
            let answer = location.map_or_else(|| response.status().to_string(), Into::into);
            ReleaseError::UnexpectedAnswer(answer)
        };
        let Some(location) = location else {
            return Err(unexpected());
        };
        if let Some((_, tag)) = location.rsplit_once("/releases/tag/") {
            let version = tag.strip_prefix('v').and_then(|v| Version::parse(v).ok());
            return version.map(Some).ok_or_else(unexpected);
        }
        if location.ends_with("/releases") {
            return Ok(None);
        }
        Err(unexpected())
    }

    /// Replaces the binary at `exe` with release `version` for `target`, or changes nothing.
    /// Returns the version then installed, which is newer than `version` if someone else put a
    /// newer release there.
    pub async fn install(
        &self,
        version: &Version,
        target: &str,
        exe: &Path,
    ) -> Result<Version, ReleaseError> {
        // A symlinked install keeps its link: the file it names is the one replaced.
        let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_owned());
        let lock = lock(exe.parent().unwrap_or(Path::new("/")))?;

        let installed = {
            let exe = exe.clone();
            tokio::task::spawn_blocking(move || ask(&exe)).await?
        };
        if let Ok(installed) = installed
            && installed.release
            && installed.version >= *version
        {
            return Ok(installed.version);
        }

        let url = format!("{}/download/v{version}/miso-{target}.tar.gz", self.base);
        let client = client(https_only(), DOWNLOAD_TIMEOUT)?;
        let archive = fetch(&client, &url, self.max_archive).await?;
        let checksum = fetch(&client, &format!("{url}.sha256"), MAX_CHECKSUM).await?;

        let (version, max_binary) = (version.clone(), self.max_binary);
        tokio::task::spawn_blocking(move || {
            // Held until the rename, even if the caller stops waiting.
            let _lock = lock;
            verify(&archive, &checksum)?;
            swap(&unpack(&archive, max_binary)?, &version, &exe)?;
            Ok(version)
        })
        .await?
    }
}

/// Made for each use: it fails where the system has no CA certificates, and that must fail a
/// check, not the Daemon's start.
fn client(redirect: redirect::Policy, timeout: Duration) -> reqwest::Result<Client> {
    Client::builder()
        .user_agent("miso")
        .referer(false)
        .redirect(redirect)
        .timeout(timeout)
        .build()
}

/// An asset is served from another host, which only https may reach.
fn https_only() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        if attempt.url().scheme() != "https" {
            attempt.error("a redirect left https")
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

async fn fetch(client: &Client, url: &str, max: u64) -> Result<Vec<u8>, ReleaseError> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if (body.len() + chunk.len()) as u64 > max {
            return Err(ReleaseError::TooLarge(max));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// One install at a time in `dir`.
fn lock(dir: &Path) -> Result<File, ReleaseError> {
    let unwritable = |source| ReleaseError::Unwritable {
        dir: dir.into(),
        source,
    };
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(LOCK_FILE))
        .map_err(unwritable)?;
    match flock_exclusive(&file) {
        Ok(()) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(ReleaseError::Busy),
        Err(error) => Err(unwritable(error)),
    }
}

/// `probe`, waiting out a fork elsewhere that still holds a just-written file open for writing,
/// which Linux refuses to run.
fn ask(exe: &Path) -> Result<Probed, ProbeError> {
    let mut attempts = 50;
    loop {
        match probe(exe, PROBE_TIMEOUT) {
            Err(ProbeError::NotRun(error))
                if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts > 0 =>
            {
                attempts -= 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            answer => return answer,
        }
    }
}

/// `checksum` is a `shasum` line: the hex digest, then the file's name.
fn verify(archive: &[u8], checksum: &[u8]) -> Result<(), ReleaseError> {
    let actual: String = Sha256::digest(archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let expected = checksum.split(u8::is_ascii_whitespace).next();
    if expected.is_some_and(|expected| expected.eq_ignore_ascii_case(actual.as_bytes())) {
        Ok(())
    } else {
        Err(ReleaseError::Checksum)
    }
}

/// The contents of the regular file `miso` at the top of the archive. Nothing is written by the
/// archive's own names, so no other entry can do anything.
fn unpack(archive: &[u8], max: u64) -> Result<Vec<u8>, ReleaseError> {
    // Bounds what a small download can expand to while it is searched.
    let tar = GzDecoder::new(archive).take(max.saturating_add(1 << 20));
    let mut tar = tar::Archive::new(tar);
    for entry in tar.entries().map_err(ReleaseError::Archive)? {
        let entry = entry.map_err(ReleaseError::Archive)?;
        if *entry.path_bytes() != *BINARY.as_bytes() || !entry.header().entry_type().is_file() {
            continue;
        }
        if entry.size() > max {
            return Err(ReleaseError::TooLarge(max));
        }
        let mut binary = Vec::new();
        entry
            .take(max)
            .read_to_end(&mut binary)
            .map_err(ReleaseError::Archive)?;
        return Ok(binary);
    }
    Err(ReleaseError::NoBinary)
}

/// Writes `binary` beside `exe`, and renames it over `exe` once it says it is `version`.
fn swap(binary: &[u8], version: &Version, exe: &Path) -> Result<(), ReleaseError> {
    let unwritable = |source| ReleaseError::Unwritable {
        dir: exe.parent().unwrap_or(Path::new("/")).into(),
        source,
    };
    let staged = StagedExecutable::beside(exe, binary).map_err(unwritable)?;
    let said = ask(staged.path())?.version;
    if said != *version {
        return Err(ReleaseError::WrongVersion(said));
    }
    staged.replace(exe).map_err(unwritable)
}

#[cfg(test)]
mod tests;
