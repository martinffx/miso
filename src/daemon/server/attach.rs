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

use std::sync::Arc;

use super::follow::Follow;
use super::read::take_start;
use crate::agent::live_session::attach::{Attachment, FeedHandle, Start};
use crate::agent::types::event::LiveDelta;
use crate::agent::types::{LiveChange, LiveState, Session};
use crate::daemon::sessions::Attached;
use crate::protocol::{RpcError, ServerError, ServerResult, Snapshot, Update};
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
        seq,
        live: live_changes(session.live(), true),
        session: *session,
        children: listed,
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

/// The live state a snapshot's Session lacks, as the Live Changes that rebuild it. Config is the
/// root's alone; children are not here, they travel in `children`.
pub(super) fn live_changes(live: &LiveState, root: bool) -> Vec<LiveChange> {
    let mut changes = Vec::new();
    if !live.mode().is_empty() {
        changes.push(LiveChange::Mode(live.mode().to_owned()));
    }
    if let Some(config) = live.config().filter(|_| root) {
        changes.push(LiveChange::Config(Arc::clone(config)));
    }
    if let Some(error) = live.error() {
        changes.push(LiveChange::Error(Some((**error).clone())));
    }
    if let Some(submission_id) = live.preparation_submission() {
        changes.push(LiveChange::PreparationFailed {
            submission_id,
            failures: live.preparation_failures().into_iter().collect(),
        });
    }
    changes
}

/// Each running tool's latest progress, as the deltas that follow the snapshot at `seq`.
pub(super) fn progress(session: &Session, seq: Seq) -> Vec<Update> {
    session
        .live()
        .tool_progress()
        .iter()
        .map(|(item_id, progress)| Update::Delta {
            after_seq: seq,
            delta: LiveDelta::ToolProgress {
                item_id: *item_id,
                progress: (**progress).clone(),
            },
        })
        .collect()
}

/// A store or log failure, which the Client sees as the store failing.
pub(super) fn io(error: impl std::fmt::Display) -> RpcError {
    tracing::warn!(%error, "attach could not read the Session");
    RpcError::Server(ServerError::Io {
        message: "the Session store failed".into(),
    })
}
