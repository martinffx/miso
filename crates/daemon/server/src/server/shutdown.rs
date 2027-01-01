//! The stop a Client asks for, and the notice a deliberate stop sends every connection.
//!
//! `shutdown` is answered before the Daemon hears of it, so the Client that asked has read its
//! reply before the stop begins. The first request answered decides what kind of stop it is: a
//! later one changes nothing. A plain stop and a signal stop the Daemon with no word to any
//! Client. A deliberate stop (`miso stop`) tells every connection that the Daemon is going, and
//! all of those notices share one deadline: a Client that does not read cannot hold the stop up.

use std::future;
use std::time::Duration;

use tokio::sync::watch;

/// How long a deliberate stop waits for every connection to write its notice.
pub(crate) const NOTICE_DEADLINE: Duration = Duration::from_millis(250);

/// Which stop a Client asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShutdownKind {
    /// A plain `shutdown`: `/restart`, or a Daemon this build cannot talk to being replaced. The
    /// Daemon stops as a signal stops it, and no Client is told.
    Restart,
    /// `miso stop`, the stop the user asked for. The Daemon stops as a signal stops it, and every
    /// Client is told, so that none of them starts it again on its own.
    Deliberate,
}

/// The stops Clients ask for, and the notice of a deliberate one. Shared by every Server of the
/// Daemon and by its accept loop.
#[derive(Default)]
pub(crate) struct Shutdown {
    /// The first request answered; `None` until a Client has asked.
    asked: watch::Sender<Option<ShutdownKind>>,
    /// Whether a deliberate stop has been announced. Every connection holds a receiver until it
    /// has written the notice.
    announced: watch::Sender<bool>,
}

impl Shutdown {
    /// Records that a Client asked for a stop, once its answer is written. Only the first counts.
    pub(crate) fn request(&self, kind: ShutdownKind) {
        self.asked.send_if_modified(|asked| {
            if asked.is_some() {
                return false;
            }
            *asked = Some(kind);
            true
        });
    }

    /// Resolves with the first stop a Client asked for.
    pub(crate) async fn requested(&self) -> ShutdownKind {
        let mut asked = self.asked.subscribe();
        loop {
            if let Some(kind) = *asked.borrow_and_update() {
                return kind;
            }
            // The Server holds the sender for as long as it serves, so this does not end; a
            // plain stop is the safe reading if it ever does.
            if asked.changed().await.is_err() {
                return ShutdownKind::Restart;
            }
        }
    }

    /// The notice one connection holds, taken before its task is spawned so that a stop announced
    /// from then on reaches it.
    pub(crate) fn notice(&self) -> StopNotice {
        StopNotice(self.announced.subscribe())
    }

    /// Announces a deliberate stop to every connection holding a notice.
    pub(crate) fn announce(&self) {
        self.announced.send_replace(true);
    }

    /// Resolves once every connection has written its notice and dropped it, or `NOTICE_DEADLINE`
    /// has passed, whichever comes first: a Client that does not read cannot hold the stop up.
    pub(crate) async fn notices_written(&self) {
        if tokio::time::timeout(NOTICE_DEADLINE, self.announced.closed())
            .await
            .is_err()
        {
            tracing::warn!("a Client did not take its notice of the stop in time");
        }
    }
}

/// One connection's notice of a deliberate stop. Dropping it says that the notice is written,
/// which is what the Daemon waits for.
pub(crate) struct StopNotice(watch::Receiver<bool>);

impl StopNotice {
    /// Resolves once a deliberate stop is announced. Nothing is lost when `select!` drops the
    /// future and asks again: the notice stays until the value has been seen.
    pub(crate) async fn stopped(&mut self) {
        loop {
            if *self.0.borrow_and_update() {
                return;
            }
            if self.0.changed().await.is_err() {
                // No Server is left to announce a stop on this connection.
                future::pending::<()>().await;
            }
        }
    }
}
