//! The marker of each live root, `sessions-live/<session id>.json` beside the Session Store: its
//! Session Origin, so that the next Daemon finds the roots a stop left behind. That Daemon's
//! wake pass opens those with work to continue, as a Client would.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use futures::StreamExt;
use miso_client::OpenStart;
use miso_core::fs_private::{read_private_file, replace_private_file};
use miso_core::project::{ClientEnv, Project, SessionOrigin};
use miso_session::{SessionStore, SessionStoreError};
use uuid::Uuid;

use super::{Claim, SessionRegistry, wait};
use crate::login_env::login_env;

/// How many marked Sessions are taken up at once.
const AT_ONCE: usize = 4;

/// Takes up the work that the marked Sessions were cut off from, with no Client. `own` is the
/// Daemon's environment, from which each login shell starts.
pub(crate) async fn wake_cut_off(registry: SessionRegistry, own: ClientEnv) {
    let Some(markers) = registry.0.markers.clone() else {
        return;
    };
    let listed = markers.clone();
    let ids = match off_executor(move || listed.list()).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(%error, "could not list the live markers, so no Session is woken");
            return;
        }
    };
    futures::stream::iter(ids)
        .for_each_concurrent(AT_ONCE, |id| {
            // On a task of its own, so that a panic ends neither the pass nor the Daemon.
            let woken = tokio::spawn(wake(registry.clone(), markers.clone(), own.clone(), id));
            async move {
                if let Err(error) = woken.await {
                    tracing::warn!(session = %id, %error, "waking the Session failed");
                }
            }
        })
        .await;
}

async fn wake(registry: SessionRegistry, markers: Markers, own: ClientEnv, id: Uuid) {
    // The slot is held while the marker and the log are read, so no root can start meanwhile and
    // a marker removed here is never a live root's.
    let slot = loop {
        match registry.0.roots.claim(id) {
            Claim::Vacant(slot) => break slot,
            // A root that is there already owns its marker.
            Claim::Joined(_) => return,
            // A Client's open can still fail, and a root that closes removes its marker first.
            Claim::Wait(done) => wait(done).await,
        }
    };
    let (reader, store_root) = (markers.clone(), registry.0.store_root.clone());
    let found = tokio::task::spawn_blocking(move || reader.inspect(store_root, id))
        .await
        .unwrap_or_else(|error| Found::Unreadable(error.to_string()));
    let (workspace_root, launch_directory) = match found {
        Found::CutOff {
            workspace_root,
            launch_directory,
        } => (workspace_root, launch_directory),
        Found::Nothing => return markers.remove(id).await,
        Found::Gone(why) => {
            tracing::warn!(session = %id, %why, "the marked Session is not there to wake");
            return markers.remove(id).await;
        }
        Found::Unreadable(why) => {
            tracing::warn!(session = %id, %why, "could not read the marked Session");
            return;
        }
    };
    // A Client that opens the Session is not kept waiting for the login shell.
    drop(slot);
    let env = match login_env(&own, &launch_directory).await {
        Ok(env) => env,
        Err(error) => {
            tracing::warn!(session = %id, %error,
                "the Session waits for a Client to bring its environment");
            return;
        }
    };
    // Joins the root if a Client opened it meanwhile. The seat goes at once: the work holds it.
    // From the Workspace Root, where the log was found: the Launch Directory may be a repository
    // of its own by now. The Session keeps its own Launch Directory.
    let opened = registry.open(OpenStart::Resume { id }, workspace_root, env);
    if let Err(error) = opened.await {
        tracing::warn!(session = %id, %error, "could not open the Session to continue its work");
    }
}

/// What a marker leads to.
enum Found {
    /// Work to continue, the root to open it from and the directory for its login shell.
    CutOff {
        workspace_root: PathBuf,
        launch_directory: PathBuf,
    },
    /// Nothing to do, so the marker goes.
    Nothing,
    /// The marker leads nowhere, so it goes too, with a warning.
    Gone(String),
    /// It may read another time, or by another build, so the marker stays.
    Unreadable(String),
}

/// The folder of the markers. A failure here warns and no more: the root runs on, and at worst is
/// not woken by itself.
#[derive(Debug, Clone)]
pub(super) struct Markers(PathBuf);

impl Markers {
    pub(super) fn beside(store_root: &Path) -> Self {
        Self(store_root.join("sessions-live"))
    }

    pub(super) async fn write(&self, id: Uuid, origin: SessionOrigin) {
        let path = self.path(id);
        let target = path.clone();
        let written =
            off_executor(move || replace_private_file(&target, &serde_json::to_vec(&origin)?));
        if let Err(error) = written.await {
            tracing::warn!(session = %id, path = %path.display(), %error,
                "could not mark the Session live, so it will not be woken after a restart");
        }
    }

    /// The Sessions marked. Only `<id>.json` is a marker: a write's temporary file is beside it.
    fn list(&self) -> io::Result<Vec<Uuid>> {
        let entries = match fs::read_dir(&self.0) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            let id = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|stem| {
                    Uuid::parse_str(stem)
                        .ok()
                        .filter(|id| id.to_string() == stem)
                });
            ids.extend(id);
        }
        Ok(ids)
    }

    /// Reads the marker and the log it names, without the log's lock.
    fn inspect(&self, store_root: PathBuf, id: Uuid) -> Found {
        let read = read_private_file(&self.path(id))
            .and_then(|text| Ok(serde_json::from_str::<SessionOrigin>(&text)?));
        let origin = match read {
            Ok(origin) => origin,
            // Its root closed since the folder was listed.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Nothing,
            Err(error) => return Found::Gone(format!("its marker cannot be read: {error}")),
        };
        let root = origin.workspace_root();
        if fs::metadata(root).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
            return Found::Gone(format!("its folder {} is gone", root.display()));
        }
        // As opening it does, for a Launch Directory that is gone.
        let launch_directory = match origin.launch_directory() {
            launch if launch.is_dir() => launch,
            _ => root,
        }
        .to_path_buf();
        let workspace_root = root.to_path_buf();
        let project = match Project::from_origin(&origin) {
            Ok(project) => project,
            Err(error) => return Found::Unreadable(error.to_string()),
        };
        let store = SessionStore::from_config_root(store_root, project, origin);
        let session = match store.read(id) {
            Ok(stored) => stored.session,
            Err(error @ SessionStoreError::NotFound { .. }) => {
                return Found::Gone(error.to_string());
            }
            Err(error) => return Found::Unreadable(error.to_string()),
        };
        match store.children_to_recover(&session) {
            Ok(children)
                if session.has_work_to_wake(children.iter().map(|child| &child.session)) =>
            {
                Found::CutOff {
                    workspace_root,
                    launch_directory,
                }
            }
            Ok(_) => Found::Nothing,
            Err(error) => Found::Unreadable(error.to_string()),
        }
    }

    pub(super) async fn remove(&self, id: Uuid) {
        let path = self.path(id);
        let target = path.clone();
        match off_executor(move || std::fs::remove_file(target)).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(session = %id, path = %path.display(), %error,
                    "could not remove the Session's live marker");
            }
            _ => {}
        }
    }

    fn path(&self, id: Uuid) -> PathBuf {
        self.0.join(format!("{id}.json"))
    }
}

async fn off_executor<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
