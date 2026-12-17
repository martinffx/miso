//! Reads the Server makes to start or catch up a Client: the start an `Attachment` holds, and a
//! finished child's Session Log. The log layout and the blocking IO are known here and nowhere
//! else in the Server.

use uuid::Uuid;

use crate::agent::live_session::attach::{Attachment, Start};
use crate::agent::types::Session;
use crate::session_store::log::{LogError, LogLine, Seq, read_log};
use crate::session_store::{SessionStore, SessionStoreError};

/// Takes the start out of `attachment`, leaving it to stream only. The start is read once, to
/// answer the Client, so it is moved out rather than cloned.
pub(super) fn take_start(attachment: &mut Attachment) -> Start {
    std::mem::replace(&mut attachment.start, Start::Events(Vec::new()))
}

/// Every line a finished child wrote, in order. A child stored as a record not yet imported into
/// a log has no file to read, and that is an error: callers say what they do without it.
pub(super) async fn finished_lines(
    store: &SessionStore,
    root: Uuid,
    child: Uuid,
) -> Result<Vec<LogLine>, LogError> {
    let path = store.child_log_path(root, child);
    tokio::task::spawn_blocking(move || read_log(&path))
        .await
        .map_err(|error| LogError::Io(std::io::Error::other(error)))?
}

/// A finished child's Session and the seq of its last line.
pub(super) async fn finished_session(
    store: &SessionStore,
    root: Uuid,
    child: Uuid,
) -> Result<(Seq, Session), SessionStoreError> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || {
        // One read gives both: the Subagent may start again and write between two.
        let lines = match read_log(&store.child_log_path(root, child)) {
            Err(LogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            lines => lines?,
        };
        match lines.last() {
            Some(last) => Ok((last.seq, store.stored_from_lines(&lines, child)?.session)),
            // A v4/v5 record not imported into a log yet has no line to read, so no seq.
            None => Ok((0, store.read_child(root, child)?.session)),
        }
    })
    .await
    .map_err(|error| SessionStoreError::Io(std::io::Error::other(error)))?
}
