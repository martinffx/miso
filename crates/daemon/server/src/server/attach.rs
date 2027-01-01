//! What `attach` starts a Client from: a snapshot of the root, the list of its Subagents, and the
//! `Follow` that streams what comes next. Each Subagent's Session arrives in its own message, when
//! the Client asks for it with `subagent`.
//!
//! The answer is always a snapshot. Live Changes are never logged, so lines alone would miss a
//! Mode or Config change, an Error, a failed preparation, and any child that started and finished
//! while the Client was away. Live state rides in the snapshot as Live Changes, except a running
//! tool's progress: that exists only as a Live Delta, so it is sent right after the response,
//! before any update.

use super::follow::Follow;
use super::read::take_start;
use crate::sessions::Attached;
use miso_client::{ListedSubagent, RpcError, ServerError, ServerResult, Snapshot, progress};
use miso_core::session_log::Seq;
use miso_core::types::{ResultAttribution, Session, Turn};
use miso_session::{Attachment, FeedHandle, Start};

/// Starts a follow of the Session `attached` holds, from a snapshot of it and the list of its
/// Subagents.
pub(super) async fn attach(attached: &Attached) -> Result<(ServerResult, Follow), RpcError> {
    let feed = attached.feed();
    let children = feed.children();
    let (root, seq, session) = attach_snapshot(&feed).await?;
    let mut follow = Follow::new(root.session_id, children, attached.store());
    for update in progress(&session, seq) {
        follow.send(root.session_id, update);
    }
    let listed = list_subagents(&session);
    follow.listed(
        listed
            .iter()
            .map(|listed| (listed.session_id, listed.assignment_number)),
    );
    follow.watch(root);
    let result = ServerResult::Snapshot(Box::new(Snapshot {
        sandbox: Some(attached.sandbox_status()),
        ..Snapshot::of(seq, *session, listed)
    }));
    Ok((result, follow))
}

/// The Subagents the root `session` has: each one it holds a copy of (a running or a just-finished
/// Subagent), in the order it lists them, and then each one known only from a `Delegated Result`
/// in its own turns (a finished Subagent whose log the root no longer holds). A Subagent that is
/// neither is left out with a warning.
fn list_subagents(session: &Session) -> Vec<ListedSubagent> {
    let mut listed: Vec<ListedSubagent> = Vec::new();
    for (child_id, copy) in session.live().children() {
        match ListedSubagent::of(copy) {
            Some(entry) => listed.push(entry),
            None => tracing::warn!(%child_id, "the root listed a child that is not a Subagent"),
        }
    }
    for result in latest_results(session) {
        if listed
            .iter()
            .any(|known| known.session_id == result.child_session_id)
        {
            continue;
        }
        listed.push(ListedSubagent::from_result(result));
    }
    listed
}

/// The latest `Delegated Result` of each Subagent the root's turns hold, in the order its turns
/// give them.
fn latest_results(session: &Session) -> Vec<&ResultAttribution> {
    let mut latest: Vec<&ResultAttribution> = Vec::new();
    for turn in session.turns() {
        let Turn::DelegatedResult(result) = &**turn else {
            continue;
        };
        let attribution = result.attribution();
        match latest
            .iter_mut()
            .find(|known| known.child_session_id == attribution.child_session_id)
        {
            Some(known) if known.assignment_number <= attribution.assignment_number => {
                *known = attribution;
            }
            Some(_) => {}
            None => latest.push(attribution),
        }
    }
    latest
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
