//! Reads the Server makes to start or catch up a Client: the start an `Attachment` holds, and a
//! finished child's Session Log. The log layout and the blocking IO are known here and nowhere
//! else in the Server.

use uuid::Uuid;

use miso_client::{RpcError, ServerError};
use miso_core::session_log::{LogLine, Seq};
use miso_core::types::Session;
use miso_session::{Attachment, Start};
use miso_session::{LogError, read_log};
use miso_session::{SessionStore, SessionStoreError};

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
    tokio::task::spawn_blocking(move || store.read_child_with_seq(root, child))
        .await
        .map_err(|error| SessionStoreError::Io(std::io::Error::other(error)))?
        .map(|(seq, stored)| (seq, stored.session))
}

/// What the Server refuses a `subagent` request with, from the failure to read its log: a
/// Subagent there is no log for is `NotFound`, one whose log cannot be parsed or validated is
/// `Corrupt`, and any other read failure is `Io`.
pub(super) fn subagent_error(error: SessionStoreError) -> RpcError {
    let message = error.to_string();
    RpcError::Server(match error {
        SessionStoreError::NotFound { .. } => ServerError::NotFound { message },
        SessionStoreError::Parse(_)
        | SessionStoreError::Validation(_)
        | SessionStoreError::UnsupportedFormat { .. }
        | SessionStoreError::OnlyUnsupportedSessions { .. } => ServerError::Corrupt { message },
        SessionStoreError::Io(_) => ServerError::Io { message },
    })
}
