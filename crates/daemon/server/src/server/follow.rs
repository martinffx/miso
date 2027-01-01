//! A Client's follow of one root and the children it runs: every feed's updates, merged into
//! one ordered stream of `session/update` messages.
//!
//! Each feed has one read outstanding at a time, so a feed's own updates keep their order. Across
//! feeds the order that matters is kept by hand: a child's `Committed` lines follow the root's
//! `ChildStarted`, and its last updates come before the root's `ChildEnded`. The root announces a
//! child's end only after the child wrote its last line, so everything the child will ever send
//! is already queued on its feed by then, and the feed closes by itself when the child's Live
//! Session drops: the Server holds the root's `ChildEnded` until the child's feed reads `Closed`.
//!
//! The root's feed ends: `Closed`, and nothing more is followed. Any feed falls behind, or a
//! child cannot be caught up: `Lagged`, and nothing more is followed, because the Client attaches
//! again and starts from a snapshot of the root and every child together. `Lagged` always names
//! the root, the Session the Client attaches again, whichever feed fell behind. A child's feed
//! ends: that child is no longer followed, and no `Closed` is sent, because the
//! root's `ChildEnded` already says so.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;

use futures::stream::{FuturesUnordered, StreamExt};
use uuid::Uuid;

use super::attach::attach_snapshot;
use super::read::{finished_lines, finished_session, take_start};
use miso_client::{ChildSnapshot, RpcError, ServerMessage, Update, progress};
use miso_core::session_log::LogLine;
use miso_core::session_log::SessionUpdate;
use miso_core::types::{LiveChange, Session};
use miso_session::SessionStore;
use miso_session::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};

type Pending = Pin<Box<dyn Future<Output = Step> + Send>>;

/// What one read of a feed found.
enum Read {
    Update(SessionUpdate),
    /// The Live Session ended or closed its log: nothing more will come.
    Closed,
    /// The Server fell behind and missed updates.
    Lagged,
}

/// What a finished read or catch-up hands back to the follow.
enum Step {
    /// A feed was read; its attachment comes back to be read again.
    Feed {
        id: Uuid,
        attachment: Attachment,
        read: Read,
    },
    /// A child `ChildStarted` announced has been caught up, or could not be.
    Joined { id: Uuid, caught: Option<Caught> },
}

/// A child's lines so far and, for a running child, the live state captured with those lines
/// and the feed of subsequent updates. A finished child's breakdown arrives with `ChildEnded`.
struct Caught {
    lines: Vec<LogLine>,
    attachment: Option<Attachment>,
}

/// The root's feed, parked until an ended child's feed has closed and its updates have been sent, so that they
/// come before the root's `ChildEnded`.
struct Held {
    child: Uuid,
    ended: ServerMessage,
    root: Attachment,
}

pub(super) struct Follow {
    /// Dropping this follow revokes the terminal's review capability.
    pub(super) plan_reviews: Option<std::sync::Arc<()>>,
    root: Uuid,
    children: ChildFeeds,
    store: SessionStore,
    /// Messages ready to send, in order.
    outbox: VecDeque<ServerMessage>,
    pending: FuturesUnordered<Pending>,
    /// The children still followed, joining or attached.
    running: HashSet<Uuid>,
    held: Option<Held>,
}

impl Follow {
    pub(super) fn new(root: Uuid, children: ChildFeeds, store: SessionStore) -> Self {
        Self {
            root,
            children,
            store,
            plan_reviews: None,
            outbox: VecDeque::new(),
            pending: FuturesUnordered::new(),
            running: HashSet::new(),
            held: None,
        }
    }

    /// Sends `update` about Session `id` before anything the feeds bring.
    pub(super) fn send(&mut self, id: Uuid, update: Update) {
        self.outbox.push_back(ServerMessage::SessionUpdate {
            session_id: id,
            update,
        });
    }

    /// Follows the feed `attachment` started, of the root or of a running child.
    pub(super) fn watch(&mut self, attachment: Attachment) {
        if attachment.session_id != self.root {
            self.running.insert(attachment.session_id);
        }
        self.read(attachment);
    }

    fn read(&mut self, mut attachment: Attachment) {
        let id = attachment.session_id;
        self.pending.push(Box::pin(async move {
            let read = attachment.recv().await.into();
            Step::Feed {
                id,
                attachment,
                read,
            }
        }));
    }

    /// The next message, or `None` when nothing is followed any more. Cancel safe: a step is
    /// taken off `pending` and applied with no await between.
    pub(super) async fn next(&mut self) -> Option<ServerMessage> {
        loop {
            if let Some(message) = self.outbox.pop_front() {
                return Some(message);
            }
            let step = self.pending.next().await?;
            self.apply(step);
        }
    }

    fn apply(&mut self, step: Step) {
        match step {
            Step::Joined { caught: None, .. } => self.stop_with(Update::Lagged),
            Step::Joined {
                id,
                caught: Some(Caught { lines, attachment }),
            } => {
                let after_seq = lines.last().map_or(0, |line| line.seq);
                if !lines.is_empty() {
                    self.send(id, Update::Committed { lines });
                }
                match attachment {
                    Some(mut attachment) => {
                        if let Some(pause) = attachment.provider_pause {
                            let change = LiveChange::ProviderPause(Some(pause));
                            self.send(id, Update::Live { after_seq, change });
                        }
                        if let Some(details) = attachment.context_breakdown.take() {
                            let change = LiveChange::ContextBreakdown(Some(details));
                            self.send(id, Update::Live { after_seq, change });
                        }
                        if let Some(capabilities) = attachment.runtime_capabilities.take() {
                            let change = LiveChange::RuntimeCapabilities(Some(capabilities));
                            self.send(id, Update::Live { after_seq, change });
                        }
                        if !attachment.external_permissions.is_empty() {
                            let change = LiveChange::ExternalPermissions(std::mem::take(
                                &mut attachment.external_permissions,
                            ));
                            self.send(id, Update::Live { after_seq, change });
                        }
                        self.read(attachment);
                    }
                    None => self.child_done(id),
                }
            }
            Step::Feed {
                id,
                attachment,
                read,
            } => match read {
                Read::Lagged => self.stop_with(Update::Lagged),
                Read::Closed if id == self.root => self.stop_with(Update::Closed),
                Read::Closed => self.child_done(id),
                Read::Update(update) => self.forward(id, attachment, update),
            },
        }
    }

    fn forward(&mut self, id: Uuid, attachment: Attachment, update: SessionUpdate) {
        let mut ended = None;
        if id == self.root
            && let SessionUpdate::Live { change, .. } = &update
        {
            match change {
                LiveChange::ChildStarted { session_id, .. } => self.join(*session_id),
                LiveChange::ChildEnded { session_id, .. } => ended = Some(*session_id),
                _ => {}
            }
        }
        let message = ServerMessage::SessionUpdate {
            session_id: id,
            update: update.into(),
        };
        match ended.filter(|child| self.running.contains(child)) {
            // The child's last updates are queued ahead of this one: its reads send them until
            // its feed closes, then this.
            Some(child) => {
                self.held = Some(Held {
                    child,
                    ended: message,
                    root: attachment,
                });
            }
            None => {
                self.outbox.push_back(message);
                self.read(attachment);
            }
        }
    }

    /// Catches up on a child the root has announced, and follows it if it is still running.
    fn join(&mut self, child: Uuid) {
        if !self.running.insert(child) {
            return;
        }
        let (feed, store, root) = (self.children.get(child), self.store.clone(), self.root);
        self.pending.push(Box::pin(async move {
            Step::Joined {
                id: child,
                caught: catch_up(feed, &store, root, child).await,
            }
        }));
    }

    /// Stops following `child`, and sends the root's `ChildEnded` that waited for it.
    fn child_done(&mut self, child: Uuid) {
        self.running.remove(&child);
        if self.held.as_ref().is_some_and(|held| held.child == child)
            && let Some(Held { ended, root, .. }) = self.held.take()
        {
            self.outbox.push_back(ended);
            self.read(root);
        }
    }

    /// Ends the follow after `update` about the root, which the Client answers by attaching again.
    fn stop_with(&mut self, update: Update) {
        self.pending.clear();
        self.running.clear();
        self.held = None;
        self.send(self.root, update);
    }

    /// A child the root lists, and, if it is still running, the start of following it. A
    /// finished child whose Session Log cannot be read is skipped, as the Session Store skips it
    /// when listing children.
    pub(super) async fn child_snapshot(
        &mut self,
        child: Uuid,
        copy: &Session,
    ) -> Result<Option<ChildSnapshot>, RpcError> {
        let Some(feed) = self.children.get(child) else {
            return Ok(
                match finished_session(&self.store, self.root, child).await {
                    // Only the root's copy of a finished child holds what happened to it (its error).
                    Ok((seq, session)) => {
                        // The child's log can advance between the root snapshot and feed removal.
                        let matching = copy.delegation().zip(session.delegation()).is_some_and(
                            |(previous, latest)| {
                                previous.is_settled()
                                    && previous.assignment_number() == latest.assignment_number()
                            },
                        );
                        let mut snapshot = ChildSnapshot::of(child, seq, session, copy.live());
                        if !matching {
                            snapshot.context_breakdown = None;
                        }
                        Some(snapshot)
                    }
                    Err(error) => {
                        tracing::warn!(%child, %error, "skipping a finished child that cannot be read");
                        None
                    }
                },
            );
        };
        let (attachment, seq, session) = attach_snapshot(&feed).await?;
        for update in progress(&session, seq) {
            self.send(child, update);
        }
        self.watch(attachment);
        let live = session.live().clone();
        Ok(Some(ChildSnapshot::of(child, seq, *session, &live)))
    }
}

impl From<Result<Option<SessionUpdate>, Lagged>> for Read {
    fn from(read: Result<Option<SessionUpdate>, Lagged>) -> Self {
        match read {
            Ok(Some(update)) => Self::Update(update),
            Ok(None) => Self::Closed,
            Err(Lagged(_)) => Self::Lagged,
        }
    }
}

// review-decision: catch-up sends a child’s committed lines, then the active Provider Pause
// and latest Context Breakdown captured at that sequence. Either can arrive before the
// Server joins the feed. If the child has already finished, ChildEnded carries its final
// breakdown. Other early Live Changes, including the first Mode and an early Error, are
// still omitted. A Client joining mid-turn sees the turn when it commits. ChildEnded
// reports failure, and reattaching restores the error for the Transcript. Reconsider if
// a Client needs earlier errors, mid-turn text or another live field before reattaching.
/// What a running or finished child has logged so far, and its feed if it is still running (its
/// log is read only when it has no feed, so it has finished);
/// `None` when it can be neither followed nor read, which the Client recovers from by attaching
/// again.
async fn catch_up(
    feed: Option<FeedHandle>,
    store: &SessionStore,
    root: Uuid,
    child: Uuid,
) -> Option<Caught> {
    // A child with a feed is running: its log is not its end, so a failed attach is not a
    // finished child.
    if let Some(feed) = feed {
        let mut attachment = match feed.attach(Some(0)).await {
            Ok(attachment) => attachment,
            Err(error) => {
                tracing::warn!(%child, %error, "could not follow a child's feed");
                return None;
            }
        };
        // Every seq is after 0, so a feed always answers with lines, never a snapshot.
        return match take_start(&mut attachment) {
            Start::Events(lines) => Some(Caught {
                lines,
                attachment: Some(attachment),
            }),
            Start::Snapshot { .. } => {
                tracing::error!(%child, "a child's feed answered from 0 with a snapshot");
                None
            }
        };
    }
    match finished_lines(store, root, child).await {
        Ok(lines) => Some(Caught {
            lines,
            attachment: None,
        }),
        Err(error) => {
            tracing::warn!(%child, %error, "could not read a finished child's log");
            None
        }
    }
}

// review-decision: these tests drive Follow directly (watch, join) over bare Live Sessions — the
// catch-up failure paths (a child with neither feed nor log, a feed that cannot attach) cannot be
// produced through a running root on demand, and the Server-level root stop is pinned in
// tests/following.rs. Reconsider if the Server tests gain a way to announce an unreadable child.
#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::project::Project;
    use miso_core::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    use miso_session::{LiveSession, StartupSessionMode};

    fn store(dir: &tempfile::TempDir) -> SessionStore {
        SessionStore::for_test(
            dir.path().join("state"),
            Project::from_cwd(dir.path()).unwrap(),
        )
    }

    fn child_of(root: Uuid) -> Session {
        Session::delegated_from(
            Session::default(),
            DelegationMetadata::new(
                root,
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect the code".into(),
                },
                "Inspection".into(),
            ),
        )
    }

    #[tokio::test]
    async fn a_follower_gets_closed_when_the_roots_feed_ends() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let live = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let attachment = live.attach(None).await.unwrap();
        let root = attachment.session_id;
        let mut follow = Follow::new(root, ChildFeeds::default(), store);
        follow.watch(attachment);

        // Dropping the Live Session closes the feed the Client follows.
        drop(live);

        let message = follow.next().await;
        assert!(
            matches!(
                message,
                Some(ServerMessage::SessionUpdate {
                    session_id,
                    update: Update::Closed
                }) if session_id == root
            ),
            "{message:?}"
        );
        assert!(follow.next().await.is_none(), "nothing more is followed");
    }

    #[tokio::test]
    async fn a_child_that_cannot_be_caught_up_ends_the_follow_with_lagged_naming_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = Uuid::new_v4();
        let mut follow = Follow::new(root, ChildFeeds::default(), store(&dir));

        // No feed, and no Session Log on disk to fall back to.
        follow.join(Uuid::new_v4());

        let message = follow.next().await;
        assert!(
            matches!(
                message,
                Some(ServerMessage::SessionUpdate {
                    session_id,
                    update: Update::Lagged
                }) if session_id == root
            ),
            "{message:?}"
        );
        assert!(follow.next().await.is_none(), "nothing more is followed");
    }

    #[tokio::test]
    async fn a_child_whose_feed_cannot_attach_ends_the_follow_with_lagged_even_with_a_readable_log()
    {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let root = Uuid::new_v4();
        let session = child_of(root);
        let child = session.id();
        let live = LiveSession::start_child(store.clone(), session).unwrap();
        let feed = live.feed_handle();
        // A closed Live Session has released its flusher, so its feed can no longer read lines,
        // while its log stays readable on disk.
        live.close().await.unwrap();
        let children = ChildFeeds::default();
        children.insert(child, feed);
        let mut follow = Follow::new(root, children, store);

        follow.join(child);

        let message = follow.next().await;
        assert!(
            matches!(
                message,
                Some(ServerMessage::SessionUpdate {
                    session_id,
                    update: Update::Lagged
                }) if session_id == root
            ),
            "{message:?}"
        );
        assert!(follow.next().await.is_none(), "nothing more is followed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_childs_snapshot_makes_its_log_private_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let root = Uuid::new_v4();
        let child = child_of(root);
        miso_session::seed_log(&store, &child);
        let path = store.child_log_path(root, child.id());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let snapshot = Follow::new(root, ChildFeeds::default(), store)
            .child_snapshot(child.id(), &child)
            .await
            .unwrap()
            .expect("the log is read");

        assert_eq!((snapshot.seq, snapshot.session), (1, child));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    mod pause;
    mod restart;
}
