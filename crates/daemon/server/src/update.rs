//! Self-Update: Miso replacing its own binary with a newer release. This holds its state and
//! decides the next step; `release` does the network and the disk. It has its own timer, as the
//! Daemon has no tick.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::future::{BoxFuture, FutureExt};
use miso_core::build::Build;
use miso_core::build::probe::{Probed, probe};
use miso_core::config::SelfUpdateSetting;
use miso_core::fs_private::{read_private_file, replace_private_file, state_dir};
use semver::Version;
use serde_json::{Value, json};
use tokio::sync::watch;

mod release;

pub use release::{RELEASES, ReleaseError, Releases};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How often the timer looks at the clock. A sleep of a day would not count the time the machine
/// was asleep.
const TICK: Duration = Duration::from_secs(60 * 60);
/// How often a Daemon with a release installed looks for a moment to restart.
const LOOK: Duration = Duration::from_secs(1);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;
type Setting = Box<dyn Fn() -> SelfUpdateSetting + Send + Sync>;

/// What Clients are told of the Self-Update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelfUpdateState {
    Current,
    Available(Version),
    Installing(Version),
    Installed(Version),
    /// The install of this version failed, for this reason.
    Failed(Version, String),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum SelfUpdateError {
    #[error("This miso was built from source; update it the way you built it")]
    SourceBuild,
    #[error(transparent)]
    Release(#[from] ReleaseError),
}

/// Where releases come from and where they go.
pub(crate) trait ReleaseSource: Send + Sync {
    /// What the installed binary says it is, if it says anything.
    fn on_disk(&self) -> BoxFuture<'_, Option<Probed>>;
    /// The latest published version.
    fn latest(&self) -> BoxFuture<'_, Result<Option<Version>, ReleaseError>>;
    /// Installs `version`, and returns the version then installed.
    fn install<'a>(&'a self, version: &'a Version) -> BoxFuture<'a, Result<Version, ReleaseError>>;
}

struct Published {
    releases: Releases,
    target: String,
    exe: PathBuf,
}

impl ReleaseSource for Published {
    fn on_disk(&self) -> BoxFuture<'_, Option<Probed>> {
        let exe = self.exe.clone();
        async move {
            let probed = tokio::task::spawn_blocking(move || probe(&exe, PROBE_TIMEOUT)).await;
            probed
                .ok()?
                .inspect_err(|error| tracing::debug!(%error, "the installed miso was not read"))
                .ok()
        }
        .boxed()
    }

    fn latest(&self) -> BoxFuture<'_, Result<Option<Version>, ReleaseError>> {
        self.releases.latest().boxed()
    }

    fn install<'a>(&'a self, version: &'a Version) -> BoxFuture<'a, Result<Version, ReleaseError>> {
        self.releases
            .install(version, &self.target, &self.exe)
            .boxed()
    }
}

/// The release build that is running, which only a release build has.
pub(crate) struct Release {
    pub(crate) running: Version,
    pub(crate) source: Box<dyn ReleaseSource>,
}

/// `update.json`.
#[derive(Default)]
struct Stored {
    last_check: Option<SystemTime>,
    latest: Option<Version>,
    skipped: Option<Version>,
}

impl Stored {
    /// A file that cannot be read counts as empty.
    fn load(file: &Path) -> Self {
        let Ok(text) = read_private_file(file) else {
            return Self::default();
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            return Self::default();
        };
        let version = |key: &str| Version::parse(json[key].as_str()?).ok();
        Self {
            last_check: json["last_check"]
                .as_u64()
                .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs))),
            latest: version("latest"),
            skipped: version("skipped"),
        }
    }

    fn save(&self, file: &Path) {
        let text = |version: &Option<Version>| version.as_ref().map(Version::to_string);
        let json = json!({
            "last_check": self.last_check
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .map(|since| since.as_secs()),
            "latest": text(&self.latest),
            "skipped": text(&self.skipped),
        });
        if let Err(error) = replace_private_file(file, json.to_string().as_bytes()) {
            tracing::warn!(%error, path = %file.display(), "the update state was not saved");
        }
    }
}

struct Memory {
    stored: Stored,
    /// The newer release already in place of the running binary.
    installed: Option<Version>,
}

struct Inner {
    release: Option<Release>,
    file: PathBuf,
    clock: Clock,
    setting: Setting,
    memory: Mutex<Memory>,
    /// Changed only under `memory`'s lock, so that a skip is never published over.
    state: watch::Sender<SelfUpdateState>,
    /// One check or install at a time.
    work: tokio::sync::Mutex<()>,
}

/// The Daemon's Self-Update. Clones share it.
#[derive(Clone)]
pub(crate) struct SelfUpdate(Arc<Inner>);

impl SelfUpdate {
    /// The Self-Update of `build`. `setting` is asked each time, as it can change.
    pub(crate) fn of(
        build: &Build,
        releases: Releases,
        setting: impl Fn() -> SelfUpdateSetting + Send + Sync + 'static,
    ) -> Self {
        let release = match build {
            Build::Source { .. } => None,
            Build::Release {
                version,
                target,
                exe,
            } => Some(Release {
                running: version.clone(),
                source: Box::new(Published {
                    releases,
                    target: target.clone(),
                    exe: exe.clone(),
                }),
            }),
        };
        let file = state_dir().join("update.json");
        Self::new(release, file, Box::new(SystemTime::now), Box::new(setting))
    }

    pub(crate) fn new(
        release: Option<Release>,
        file: PathBuf,
        clock: Clock,
        setting: Setting,
    ) -> Self {
        let memory = Memory {
            stored: Stored::load(&file),
            installed: None,
        };
        Self(Arc::new(Inner {
            release,
            file,
            clock,
            setting,
            memory: Mutex::new(memory),
            state: watch::Sender::new(SelfUpdateState::Current),
            work: tokio::sync::Mutex::new(()),
        }))
    }

    /// The state, and each change of it.
    pub(crate) fn subscribe(&self) -> watch::Receiver<SelfUpdateState> {
        self.0.state.subscribe()
    }

    /// The release to restart onto, whatever has been announced since it was installed.
    pub(crate) fn installed(&self) -> Option<Version> {
        self.memory().installed.clone()
    }

    /// Completes once a release is installed and nothing `blocked` a restart onto it at the
    /// last look.
    pub(crate) async fn restart_due(&self, blocked: impl Fn() -> bool) {
        while self.installed().is_none() || blocked() {
            tokio::time::sleep(LOOK).await;
        }
    }

    /// The timer. Never returns.
    pub(crate) async fn run(self) {
        loop {
            let setting = (self.0.setting)();
            self.tick().await;
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                () = self.turned_to_auto(setting) => self.install_offered().await,
            }
        }
    }

    /// Completes once the setting, last seen as `before`, has been changed to `auto`.
    async fn turned_to_auto(&self, mut before: SelfUpdateSetting) {
        loop {
            let now = (self.0.setting)();
            if now == SelfUpdateSetting::Auto && before != now {
                return;
            }
            before = now;
            tokio::time::sleep(LOOK).await;
        }
    }

    /// What the Daemon does by itself: the daily check, and with `auto` the install.
    pub(crate) async fn tick(&self) {
        let Ok(release) = self.release() else {
            return;
        };
        let setting = (self.0.setting)();
        if setting == SelfUpdateSetting::Off {
            return;
        }
        let _work = self.0.work.lock().await;
        if *self.0.state.borrow() == SelfUpdateState::Current {
            // What the last Daemon found, which a TUI that starts now asks about: before the
            // check, as that can take a while.
            self.announce(&self.memory(), release, false);
        }
        if self.is_due()
            && let Err(error) = self.look(release, false).await
        {
            tracing::warn!(%error, "the check for an update failed");
        }
        if setting == SelfUpdateSetting::Auto {
            let available = match &*self.0.state.borrow() {
                SelfUpdateState::Available(version) => Some(version.clone()),
                _ => None,
            };
            // A requested check announces a skipped version, which `auto` still leaves alone.
            if let Some(version) =
                available.filter(|v| self.memory().stored.skipped.as_ref() != Some(v))
            {
                self.apply(release, version).await;
            }
        }
    }

    /// A requested check, which `off` and a skipped version do not stop.
    pub(crate) async fn check(&self) -> Result<SelfUpdateState, SelfUpdateError> {
        let release = self.release()?;
        // Not held up by a download.
        let now = self.0.state.borrow().clone();
        if matches!(now, SelfUpdateState::Installing(_)) {
            return Ok(now);
        }
        let _work = self.0.work.lock().await;
        self.look(release, true).await?;
        Ok(self.0.state.borrow().clone())
    }

    /// Starts installing what is available; the state tells how it goes. The install goes on if
    /// the Client that asked goes away.
    pub(crate) fn install(&self) -> Result<(), SelfUpdateError> {
        self.release()?;
        let this = self.clone();
        tokio::spawn(async move { this.install_offered().await });
        Ok(())
    }

    /// Installs the release that is announced, also one skipped earlier.
    async fn install_offered(&self) {
        let _work = self.0.work.lock().await;
        let wanted = match &*self.0.state.borrow() {
            SelfUpdateState::Available(version) | SelfUpdateState::Failed(version, _) => {
                Some(version.clone())
            }
            _ => None,
        };
        if let (Ok(release), Some(version)) = (self.release(), wanted) {
            self.apply(release, version).await;
        }
    }

    /// Stops announcing `version`.
    pub(crate) fn skip(&self, version: Version) -> Result<(), SelfUpdateError> {
        self.release()?;
        let mut memory = self.memory();
        memory.stored.skipped = Some(version.clone());
        memory.stored.save(&self.0.file);
        let announced = matches!(
            &*self.0.state.borrow(),
            SelfUpdateState::Available(v) | SelfUpdateState::Failed(v, _) if *v == version
        );
        if announced {
            let installed = memory.installed.clone();
            self.publish(installed.map_or(SelfUpdateState::Current, SelfUpdateState::Installed));
        }
        Ok(())
    }

    fn release(&self) -> Result<&Release, SelfUpdateError> {
        self.0.release.as_ref().ok_or(SelfUpdateError::SourceBuild)
    }

    fn is_due(&self) -> bool {
        let now = (self.0.clock)();
        // A last check in the future is due too: the clock or the file is wrong.
        self.memory()
            .stored
            .last_check
            .is_none_or(|last| now.duration_since(last).map_or(true, |age| age > DAY))
    }

    /// One check, with `work` held. The installed binary is read first, so that what the install
    /// script put there is not downloaded again.
    async fn look(&self, release: &Release, requested: bool) -> Result<(), ReleaseError> {
        let on_disk = release.source.on_disk().await;
        {
            let mut memory = self.memory();
            let floor = memory.installed.as_ref().unwrap_or(&release.running);
            let replaced = on_disk
                .filter(|found| found.release && found.version > *floor)
                .map(|found| found.version);
            // Before the request, so that a failed check waits for the next daily one.
            memory.stored.last_check = Some((self.0.clock)());
            memory.stored.save(&self.0.file);
            if let Some(version) = replaced {
                memory.installed = Some(version.clone());
                self.publish(SelfUpdateState::Installed(version));
            }
        }
        let latest = release.source.latest().await?;
        let mut memory = self.memory();
        memory.stored.latest = latest;
        memory.stored.save(&self.0.file);
        self.announce(&memory, release, requested);
        Ok(())
    }

    /// Publishes what is known. Only a release newer than the running one and any installed
    /// counts.
    fn announce(&self, memory: &Memory, release: &Release, requested: bool) {
        let floor = memory.installed.as_ref().unwrap_or(&release.running);
        let newer = memory
            .stored
            .latest
            .as_ref()
            .filter(|&latest| latest > floor)
            .filter(|&latest| requested || memory.stored.skipped.as_ref() != Some(latest));
        self.publish(match (newer, &memory.installed) {
            (Some(version), _) => SelfUpdateState::Available(version.clone()),
            (None, Some(version)) => SelfUpdateState::Installed(version.clone()),
            (None, None) => SelfUpdateState::Current,
        });
    }

    /// One install, with `work` held.
    async fn apply(&self, release: &Release, version: Version) {
        self.publish(SelfUpdateState::Installing(version.clone()));
        let done = release.source.install(&version).await;
        let mut memory = self.memory();
        self.publish(match done {
            Ok(installed) => {
                memory.installed = Some(installed.clone());
                SelfUpdateState::Installed(installed)
            }
            // `miso update` is at it: not a failure of this version.
            Err(ReleaseError::Busy) => SelfUpdateState::Available(version),
            Err(error) => {
                tracing::warn!(%error, %version, "the update was not installed");
                SelfUpdateState::Failed(version, error.to_string())
            }
        });
    }

    fn publish(&self, state: SelfUpdateState) {
        self.0.state.send_if_modified(|current| {
            let changed = *current != state;
            *current = state;
            changed
        });
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.0.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
