//! The marker of each live root, `sessions-live/<session id>.json` beside the Session Store: its
//! Session Origin, so that the next Daemon finds the roots a stop left behind.

use std::io;
use std::path::{Path, PathBuf};

use miso_core::fs_private::replace_private_file;
use miso_core::project::SessionOrigin;
use uuid::Uuid;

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

async fn off_executor(work: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<()> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
