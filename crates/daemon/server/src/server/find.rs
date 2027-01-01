//! `find`: searches a Session's log on a blocking thread, after a flush, which is all it asks of
//! a running Session.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use miso_client::{FindParams, RpcError, ServerError};
use miso_core::find::Found;
use miso_session::LogError;

use crate::sessions::Attached;

/// The Client's hold on its search: dropped, the search is cancelled.
pub(super) struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Starts the search of the open root's Session, or of one of its Subagents'. The matches come
/// from the future; it runs only when that is polled.
pub(super) fn search(
    attached: &Attached,
    FindParams { session_id, query }: FindParams,
) -> (
    Running,
    impl Future<Output = Result<Found, RpcError>> + Send + use<>,
) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let running = Running(cancelled.clone());
    let root = attached.session_id();
    let store = attached.store();
    // A Subagent with no feed has nothing waiting to be written.
    let feed = if session_id == root {
        Some(attached.feed())
    } else {
        attached.feed().children().get(session_id)
    };
    let search = async move {
        let found = tokio::task::spawn_blocking(move || {
            if let Some(Err(error)) = feed.map(|feed| feed.flush_blocking()) {
                // The log still holds all that reached it.
                tracing::warn!(%error, "searching a Session log that could not be flushed");
            }
            store.find(root, session_id, &query, &|| {
                cancelled.load(Ordering::Relaxed)
            })
        })
        .await
        .map_err(|error| super::scan_failed("the search", &error))?;
        let error = match found {
            Ok(Some(found)) => return Ok(found),
            Ok(None) => ServerError::Cancelled,
            Err(LogError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                // A root writes its log with its first turn.
                if session_id == root {
                    return Ok(Found::default());
                }
                ServerError::NotFound {
                    message: format!("no Subagent {session_id} of this Session"),
                }
            }
            Err(error @ (LogError::Corrupt { .. } | LogError::Gap { .. })) => {
                ServerError::Corrupt {
                    message: error.to_string(),
                }
            }
            Err(error) => ServerError::Io {
                message: error.to_string(),
            },
        };
        Err(RpcError::Server(error))
    };
    (running, search)
}
