use std::sync::atomic::{AtomicU8, Ordering};

use tempfile::TempDir;

use super::*;

const HOUR: Duration = Duration::from_secs(60 * 60);

fn version(minor: u64) -> Version {
    Version::new(0, minor, 0)
}

/// GitHub and the installed binary.
#[derive(Default)]
struct World {
    latest: Option<Version>,
    offline: bool,
    on_disk: Option<Probed>,
    install_fails: Option<fn() -> ReleaseError>,
    checks: usize,
    installs: Vec<Version>,
}

struct Fake(Arc<Mutex<World>>);

impl ReleaseSource for Fake {
    fn on_disk(&self) -> BoxFuture<'_, Option<Probed>> {
        let on_disk = self.0.lock().unwrap().on_disk.clone();
        async move { on_disk }.boxed()
    }

    fn latest(&self) -> BoxFuture<'_, Result<Option<Version>, ReleaseError>> {
        let mut world = self.0.lock().unwrap();
        world.checks += 1;
        let answer = if world.offline {
            Err(ReleaseError::UnexpectedAnswer("offline".into()))
        } else {
            Ok(world.latest.clone())
        };
        async move { answer }.boxed()
    }

    fn install<'a>(&'a self, version: &'a Version) -> BoxFuture<'a, Result<Version, ReleaseError>> {
        let mut world = self.0.lock().unwrap();
        world.installs.push(version.clone());
        let answer = match world.install_fails {
            Some(error) => Err(error()),
            None => Ok(version.clone()),
        };
        async move { answer }.boxed()
    }
}

/// A Daemon that runs 0.2.0, with 0.3.0 published.
struct Rig {
    dir: TempDir,
    world: Arc<Mutex<World>>,
    now: Arc<Mutex<SystemTime>>,
    setting: Arc<AtomicU8>,
}

impl Rig {
    fn new(setting: SelfUpdateSetting) -> Self {
        let rig = Self {
            dir: tempfile::tempdir().unwrap(),
            world: Arc::default(),
            now: Arc::new(Mutex::new(UNIX_EPOCH + 1000 * DAY)),
            setting: Arc::default(),
        };
        rig.set(setting);
        rig.world().latest = Some(version(3));
        rig
    }

    fn set(&self, setting: SelfUpdateSetting) {
        let index = SelfUpdateSetting::ALL.iter().position(|s| *s == setting);
        self.setting.store(index.unwrap() as u8, Ordering::SeqCst);
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    fn pass(&self, time: Duration) {
        *self.now.lock().unwrap() += time;
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("update.json")
    }

    /// A Daemon that has just started.
    fn daemon(&self) -> SelfUpdate {
        let release = Release {
            running: version(2),
            source: Box::new(Fake(self.world.clone())),
        };
        let (now, setting) = (self.now.clone(), self.setting.clone());
        SelfUpdate::new(
            Some(release),
            self.file(),
            Box::new(move || *now.lock().unwrap()),
            Box::new(move || SelfUpdateSetting::ALL[usize::from(setting.load(Ordering::SeqCst))]),
        )
    }
}

fn state(update: &SelfUpdate) -> SelfUpdateState {
    update.subscribe().borrow().clone()
}

async fn settled(update: &SelfUpdate) -> SelfUpdateState {
    let mut state = update.subscribe();
    let done = |state: &SelfUpdateState| {
        matches!(
            state,
            SelfUpdateState::Installed(_) | SelfUpdateState::Failed(..)
        )
    };
    state.wait_for(done).await.unwrap().clone()
}

#[tokio::test]
async fn auto_installs_without_being_asked() {
    let rig = Rig::new(SelfUpdateSetting::Auto);
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Installed(version(3)));
    assert_eq!(update.installed(), Some(version(3)));
    assert_eq!(rig.world().installs, [version(3)]);
}

#[tokio::test]
async fn ask_waits_for_the_install_to_be_asked_for() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));
    assert!(rig.world().installs.is_empty());

    update.install().unwrap();

    assert_eq!(
        settled(&update).await,
        SelfUpdateState::Installed(version(3))
    );
}

#[tokio::test]
async fn off_does_nothing_by_itself_but_checks_when_asked() {
    let rig = Rig::new(SelfUpdateSetting::Off);
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(rig.world().checks, 0);
    assert_eq!(state(&update), SelfUpdateState::Current);

    let answer = update.check().await.unwrap();

    assert_eq!(answer, SelfUpdateState::Available(version(3)));
    assert!(rig.world().installs.is_empty());
}

#[tokio::test]
async fn a_check_is_due_after_24_hours() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    rig.daemon().tick().await;
    rig.pass(23 * HOUR);

    // A restarted Daemon asks nothing, and still announces what it found.
    let update = rig.daemon();
    update.tick().await;

    assert_eq!(rig.world().checks, 1);
    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));

    rig.pass(2 * HOUR);
    update.tick().await;

    assert_eq!(rig.world().checks, 2);
}

#[tokio::test]
async fn a_known_release_is_announced_also_when_the_check_that_is_due_fails() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    rig.daemon().tick().await;
    rig.pass(25 * HOUR);
    rig.world().offline = true;

    let update = rig.daemon();
    update.tick().await;

    assert_eq!(rig.world().checks, 2);
    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));
}

#[tokio::test(start_paused = true)]
async fn turning_auto_on_installs_the_release_on_offer_within_seconds() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    let update = rig.daemon();
    // Skipped once, then asked about again.
    update.tick().await;
    update.skip(version(3)).unwrap();
    tokio::spawn(update.clone().run());
    update.check().await.unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(rig.world().installs.is_empty());

    rig.set(SelfUpdateSetting::Auto);

    let installed = tokio::time::timeout(Duration::from_secs(5), settled(&update)).await;
    assert_eq!(installed, Ok(SelfUpdateState::Installed(version(3))));
}

#[tokio::test]
async fn a_check_is_due_when_the_clock_went_back() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    let update = rig.daemon();
    update.tick().await;
    *rig.now.lock().unwrap() -= HOUR;

    update.tick().await;

    assert_eq!(rig.world().checks, 2);
}

#[tokio::test]
async fn a_failed_check_is_retried_at_the_next_daily_check() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    rig.world().offline = true;
    let update = rig.daemon();

    update.tick().await;
    rig.pass(HOUR);
    update.tick().await;

    assert_eq!(rig.world().checks, 1);
    assert_eq!(state(&update), SelfUpdateState::Current);
    let reason = update.check().await.unwrap_err().to_string();
    assert!(reason.contains("offline"), "{reason}");

    rig.world().offline = false;
    rig.pass(25 * HOUR);
    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));
}

#[tokio::test]
async fn a_failed_install_keeps_its_reason_until_the_next_daily_check() {
    let rig = Rig::new(SelfUpdateSetting::Auto);
    rig.world().install_fails = Some(|| ReleaseError::Checksum);
    let update = rig.daemon();

    update.tick().await;
    rig.pass(HOUR);
    update.tick().await;

    let reason = ReleaseError::Checksum.to_string();
    assert_eq!(state(&update), SelfUpdateState::Failed(version(3), reason));
    assert_eq!(rig.world().installs.len(), 1);
    assert_eq!(update.installed(), None);

    rig.world().install_fails = None;
    rig.pass(25 * HOUR);
    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Installed(version(3)));
}

#[tokio::test]
async fn an_install_another_miso_holds_is_tried_again() {
    let rig = Rig::new(SelfUpdateSetting::Auto);
    rig.world().install_fails = Some(|| ReleaseError::Busy);
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));

    rig.world().install_fails = None;
    rig.pass(HOUR);
    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Installed(version(3)));
}

#[tokio::test]
async fn skip_hides_one_version_and_the_next_release_is_offered() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    let update = rig.daemon();
    update.tick().await;

    update.skip(version(3)).unwrap();

    assert_eq!(state(&update), SelfUpdateState::Current);

    // The skip is kept, and `auto` leaves the version alone too.
    rig.set(SelfUpdateSetting::Auto);
    rig.pass(25 * HOUR);
    let update = rig.daemon();
    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Current);
    let asked = update.check().await.unwrap();
    assert_eq!(asked, SelfUpdateState::Available(version(3)));
    update.tick().await;
    assert!(rig.world().installs.is_empty());

    rig.world().latest = Some(version(4));
    rig.pass(25 * HOUR);
    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Installed(version(4)));
}

#[tokio::test]
async fn an_unreadable_update_json_counts_as_empty() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    std::fs::write(rig.file(), "not json").unwrap();
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(rig.world().checks, 1);
    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));
}

#[tokio::test]
async fn a_binary_replaced_by_the_installer_counts_as_installed() {
    let rig = Rig::new(SelfUpdateSetting::Auto);
    rig.world().on_disk = Some(Probed {
        version: version(3),
        release: true,
    });
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Installed(version(3)));
    assert!(rig.world().installs.is_empty());

    // A release newer than that one still counts.
    rig.set(SelfUpdateSetting::Ask);
    rig.world().latest = Some(version(4));
    let asked = update.check().await.unwrap();

    assert_eq!(asked, SelfUpdateState::Available(version(4)));
    assert_eq!(update.installed(), Some(version(3)));
}

#[tokio::test]
async fn a_rebuilt_source_binary_is_not_a_newer_release() {
    let rig = Rig::new(SelfUpdateSetting::Ask);
    rig.world().on_disk = Some(Probed {
        version: version(9),
        release: false,
    });
    let update = rig.daemon();

    update.tick().await;

    assert_eq!(update.installed(), None);
    assert_eq!(state(&update), SelfUpdateState::Available(version(3)));
}

#[tokio::test]
async fn a_source_build_never_checks() {
    let dir = tempfile::tempdir().unwrap();
    let update = SelfUpdate::new(
        None,
        dir.path().join("update.json"),
        Box::new(SystemTime::now),
        Box::new(|| SelfUpdateSetting::Auto),
    );

    update.tick().await;

    assert_eq!(state(&update), SelfUpdateState::Current);
    assert!(matches!(
        update.check().await,
        Err(SelfUpdateError::SourceBuild)
    ));
    assert!(matches!(
        update.install(),
        Err(SelfUpdateError::SourceBuild)
    ));
}
