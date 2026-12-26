//! What `attach` starts a Client from: a snapshot of the root and of every child it lists, and the
//! `Follow` that streams what comes next.
//!
//! The answer is always a snapshot. Live Changes are never logged, so lines alone would miss a
//! Mode or Config change, an Error, a failed preparation, and any child that started and finished
//! while the Client was away.
//!
//! A running child is read from its own feed, a finished one from its Session Log. Live state
//! rides in the snapshot as Live Changes, except a running tool's progress: that exists only as a
//! Live Delta, so it is sent right after the response, before any update.

use super::follow::Follow;
use super::read::take_start;
use crate::agent::live_session::attach::{Attachment, FeedHandle, Start};
use crate::agent::types::Session;
use crate::daemon::sessions::Attached;
use crate::protocol::{RpcError, ServerError, ServerResult, Snapshot, progress};
use crate::session_store::log::Seq;

/// Starts a follow of the Session `attached` holds, from a snapshot of it and of its children.
pub(super) async fn attach(attached: &Attached) -> Result<(ServerResult, Follow), RpcError> {
    let feed = attached.feed();
    let children = feed.children();
    let (root, seq, session) = attach_snapshot(&feed).await?;
    let mut follow = Follow::new(root.session_id, children, attached.store());
    for update in progress(&session, seq) {
        follow.send(root.session_id, update);
    }
    let mut listed = Vec::new();
    for (child, copy) in session.live().children() {
        listed.extend(follow.child_snapshot(*child, copy).await?);
    }
    follow.watch(root);
    let result = ServerResult::Snapshot(Box::new(Snapshot {
        sandbox: Some(attached.sandbox_status()),
        ..Snapshot::of(seq, *session, listed)
    }));
    Ok((result, follow))
}

/// Starts a client on `feed` from a snapshot, with the feed to read from there.
pub(super) async fn attach_snapshot(
    feed: &FeedHandle,
) -> Result<(Attachment, Seq, Box<Session>), RpcError> {
    let mut attachment = feed.attach(None).await.map_err(io)?;
    // A feed attached with no seq always starts from a snapshot.
    match take_start(&mut attachment) {
        Start::Snapshot { seq, session } => Ok((attachment, seq, session)),
        Start::Events(_) => Err(io("a feed attached with no seq started from lines")),
    }
}

/// A store or log failure, which the Client sees as the store failing.
pub(super) fn io(error: impl std::fmt::Display) -> RpcError {
    tracing::warn!(%error, "attach could not read the Session");
    RpcError::Server(ServerError::Io {
        message: "the Session store failed".into(),
    })
}
